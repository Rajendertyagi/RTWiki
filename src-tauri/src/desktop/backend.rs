use super::lifecycle::{fatal, report_error, BACKEND_CRASHED_EVENT, BACKEND_STOPPED_EVENT};
use super::state::{
  backend_entry, shell_backend_mode, shell_port, take_child_from_state, BackendEntry, BackendSlot,
  ShellState,
};
use super::window::{main_window, reveal_main_window};
use crate::core::config::DEFAULT_HOST;
use crate::geom;
use crate::job;
use crate::shell;
use crate::shell::backend::{
  BackendMode, BackendOptions, BackendStart, EmbeddedBackend, LISTENER_DRAIN_TIMEOUT,
};
use crate::shell::browser_mode::{loopback_url, should_open_browser};
use crate::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use crate::sidecar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// Spawns a server this shell owns, puts it in the Job Object, records it in
/// state, and waits for health. Returns true on success. The caller must have
/// established that no server is already answering (a borrowed server is never
/// replaced).
fn spawn_owned_server(app: &AppHandle, port: u16) -> bool {
  let exe_dir = match app.try_state::<ShellState>() {
    Some(state) => state.paths.exe_dir.clone(),
    None => return false,
  };
  match sidecar::spawn_sidecar(&exe_dir, port) {
    Ok(mut child) => {
      // Wait for health while ALSO watching our child. If the child exits at
      // any point (e.g. the port was taken by a server the fast probe missed),
      // fall back to borrowed mode instead of waiting the full boot timeout or
      // claiming ownership of a server we did not start.
      let started = Instant::now();
      let deadline = started + sidecar::boot_timeout();
      let mut child_exited = false;
      let mut healthy = false;
      loop {
        if let Ok(Some(_)) = child.try_wait() {
          child_exited = true;
          break;
        }
        if sidecar::health_ok(port) {
          healthy = true;
          break;
        }
        if Instant::now() >= deadline {
          break;
        }
        std::thread::sleep(Duration::from_millis(10));
      }

      if child_exited {
        // Our server died. If another server is answering, borrow it; otherwise
        // fail with a clear message. Never hang hidden waiting for health.
        if sidecar::health_ok(port) {
          if let Some(state) = app.try_state::<ShellState>() {
            if let Ok(mut guard) = state.owns_server.lock() {
              *guard = false;
            }
          }
          log::info!("Spawned server exited (port in use); using the existing server on port {port} without owning it");
          return true;
        }
        report_error(
          app,
          "The server exited and no existing server is answering. Check logs/rtwiki.log.",
        );
        return false;
      }
      if !healthy {
        report_error(
          app,
          "The server did not become healthy in time. Check logs/rtwiki.log.",
        );
        return false;
      }

      // Our child is alive and healthy: tie it to this shell via the Job Object.
      let job = job::SidecarJob::create();
      let assigned = job.as_ref().map(|j| j.assign(child.id())).unwrap_or(false);
      if let Some(state) = app.try_state::<ShellState>() {
        if let Ok(mut guard) = state.job.lock() {
          *guard = job;
        }
        if let Ok(mut guard) = state.child.lock() {
          *guard = Some(child);
        }
        if let Ok(mut guard) = state.port.lock() {
          *guard = port;
        }
        if let Ok(mut guard) = state.owns_server.lock() {
          *guard = true;
        }
      }
      if !assigned {
        log::warn!(
          "Could not assign the server to the Job Object; OS-level kill-on-exit is unavailable"
        );
      } else {
        log::info!("Server assigned to the shell's Job Object");
      }
      true
    }
    Err(err) => {
      report_error(app, &format!("Failed to spawn sidecar: {err}"));
      false
    }
  }
}

/// Minimal crash detection: if the server this shell owns exits unexpectedly
/// (not during shutdown or restart), emit an event so the UI can show a clear
/// message with a Restart button. No respawn, no flags — the user decides.
fn watch_owned_server(app: AppHandle) {
  loop {
    std::thread::sleep(Duration::from_secs(1));
    let state = match app.try_state::<ShellState>() {
      Some(s) => s,
      None => break,
    };
    let quitting = state.quitting.lock().ok().map(|g| *g).unwrap_or(true);
    if quitting {
      break;
    }
    let owns = state.owns_server.lock().ok().map(|g| *g).unwrap_or(false);
    if !owns {
      break;
    }
    let exited = match state.child.lock() {
      Ok(mut guard) => match guard.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(Some(_))),
        None => false,
      },
      Err(_) => false,
    };
    if exited {
      log::warn!("Owned server exited unexpectedly; notifying the UI");
      let _ = app.emit(BACKEND_CRASHED_EVENT, ());
      break;
    }
  }
}

/// Starts (or borrows) the backend. Runs in parallel with WebView2 window
/// creation so the slow window engine and the backend boot overlap. Never shows
/// a dialog: on failure it logs (and the slot carries the message), and
/// `navigate_and_reveal` (which runs after the window exists) shows a clear
/// message instead of leaving a hidden window.
pub(crate) fn start_server(app: AppHandle) {
  let mode = app
    .try_state::<ShellState>()
    .map(|state| state.backend_mode)
    .unwrap_or(BackendMode::Embedded);
  if mode.uses_sidecar() {
    start_sidecar_server(app);
  } else {
    start_embedded_backend(app);
  }
}
/// Starts the embedded Rust backend and publishes it into the shell's
/// [`BackendSlot`]. The caller already runs on an OS thread (`lib.rs` spawns
/// one for `start_server`), so this runs inline: an inner `std::thread::spawn`
/// here would only add a second thread for the same work. The Tauri window is
/// created meanwhile; nothing is navigated until `/health` answers (or a
/// failure is known).
fn start_embedded_backend(app: AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let paths = state.paths.clone();
  let port = state
    .port
    .lock()
    .ok()
    .map(|guard| *guard)
    .unwrap_or(sidecar::DEFAULT_PORT);

  let options = BackendOptions {
    host: DEFAULT_HOST.to_string(),
    port,
    schedule_check_interval: None,
    schedule_kickoff: None,
  };
  let result = tauri::async_runtime::block_on(shell::backend::start_backend(&paths, options));
  let entry = match result {
    Ok(BackendStart::Running(backend)) => {
      log::info!("Embedded Rust backend listening on {}", backend.url());
      BackendEntry::Running(backend)
    }
    Ok(BackendStart::ExistingInstance { url }) => {
      log::info!("Using an existing RTWiki server at {url}; this shell does not own it");
      BackendEntry::Borrowed { url }
    }
    Err(err) => {
      let message = err.to_string();
      report_error(&app, &message);
      BackendEntry::Failed(message)
    }
  };

  // A quit that raced the startup: complete the shutdown here instead of
  // leaving the database open until process exit.
  let quitting = app
    .try_state::<ShellState>()
    .map(|state| *state.quitting.lock().unwrap_or_else(|e| e.into_inner()))
    .unwrap_or(true);
  if quitting {
    if let Some(state) = app.try_state::<ShellState>() {
      publish_startup_while_quitting(&state.backend, entry, |backend| {
        log::info!("Backend finished starting while quitting; shutting it down");
        tauri::async_runtime::block_on(backend.shutdown(Lifecycle::default_shutdown_deadline()))
      });
    }
    return;
  }

  if let Some(state) = app.try_state::<ShellState>() {
    if let BackendEntry::Running(backend) = &entry {
      if let Ok(mut guard) = state.port.lock() {
        *guard = backend.current_port();
      }
      watch_embedded_shutdown(app.clone(), backend.clone());
    }
    state.backend.publish(entry);
  }
}

/// The publication a startup-while-quitting settles on. `graceful_shutdown`
/// is blocked in [`BackendSlot::wait`] for up to `BACKEND_STARTUP_QUIT_GRACE`,
/// so every branch must publish instead of returning silently:
///
/// - a completed shutdown publishes [`BackendEntry::Stopped`];
/// - a deferred shutdown (a restore still holds the gate) publishes the
///   still-running backend, so the quit path applies the restore gate and
///   keeps RTWiki open instead of exiting under the swap;
/// - a borrowed or failed start publishes itself.
fn publish_startup_while_quitting(
  slot: &BackendSlot,
  entry: BackendEntry,
  shutdown: impl FnOnce(&EmbeddedBackend) -> ShutdownOutcome,
) {
  let settled = match entry {
    BackendEntry::Running(backend) => match startup_quit_settlement(&shutdown(&backend)) {
      StartupQuitSettlement::KeepRunning => BackendEntry::Running(backend),
      StartupQuitSettlement::Stopped => BackendEntry::Stopped,
    },
    other => other,
  };
  slot.publish(settled);
}

/// What the startup-while-quitting path does with a started backend once its
/// shutdown ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupQuitSettlement {
  /// The shutdown was deferred (a restore still holds the gate): keep the
  /// backend published so the quit path can apply the restore gate.
  KeepRunning,
  /// The backend is no longer serving: publish [`BackendEntry::Stopped`].
  Stopped,
}

/// The Running branch decision: only a deferred shutdown keeps the backend
/// running; a completed or failed shutdown means it is stopped.
fn startup_quit_settlement(outcome: &ShutdownOutcome) -> StartupQuitSettlement {
  match outcome {
    ShutdownOutcome::Deferred { .. } => StartupQuitSettlement::KeepRunning,
    ShutdownOutcome::Ok { .. } | ShutdownOutcome::Failed { .. } => StartupQuitSettlement::Stopped,
  }
}

/// Watches the HTTP shutdown signal (set by `POST /api/shutdown` or a
/// successful restore) and runs the bounded shutdown sequence through the
/// extracted [`EmbeddedBackend::shutdown_on_signal`].
///
/// The drain is now async (oneshot + timeout), so it runs on the runtime
/// instead of parking a thread. The app stays open afterwards (the restore UI
/// tells the user to reopen RTWiki), exactly as the sidecar model left the
/// shell running when its child exited.
fn watch_embedded_shutdown(app: AppHandle, backend: Arc<EmbeddedBackend>) {
  tauri::async_runtime::spawn(async move {
    let outcome = backend
      .shutdown_on_signal(Lifecycle::default_shutdown_deadline())
      .await;
    log::info!("Backend shutdown requested through the HTTP API");
    match &outcome {
      ShutdownOutcome::Ok { full_save_ok } => {
        log::info!("Backend stopped after the HTTP request (full save: {full_save_ok:?})");
      }
      ShutdownOutcome::Failed {
        stage,
        error,
        full_save_ok,
      } => {
        log::error!(
          "Backend shutdown after the HTTP request failed at {stage:?}: {error} (full save: {full_save_ok:?})"
        );
      }
      ShutdownOutcome::Deferred {
        restore_in_progress,
      } => {
        log::warn!(
          "Backend shutdown after the HTTP request was deferred (restore in progress: {restore_in_progress})"
        );
      }
    }
    // A deferred shutdown stopped nothing: the backend is still serving, so
    // announcing `backend:stopped` would tell the UI the opposite of the truth.
    if emits_backend_stopped(&outcome) {
      let _ = app.emit(BACKEND_STOPPED_EVENT, ());
    }
  });
}

/// Whether a shutdown outcome is announced as `backend:stopped`: only one that
/// actually stopped the backend, never a deferred attempt.
fn emits_backend_stopped(outcome: &ShutdownOutcome) -> bool {
  !matches!(outcome, ShutdownOutcome::Deferred { .. })
}

/// Previous process model (rollback path): start or borrow `RTWikiServer.exe`.
fn start_sidecar_server(app: AppHandle) {
  let (exe_dir, port) = match app.try_state::<ShellState>() {
    Some(state) => (
      state.paths.exe_dir.clone(),
      state
        .port
        .lock()
        .ok()
        .map(|g| *g)
        .unwrap_or(sidecar::DEFAULT_PORT),
    ),
    None => return,
  };

  // The borrowed-server check MUST happen before starting a new server: if a
  // server is already answering (e.g. browser mode), use it but never own,
  // stop, or restart it.
  if sidecar::health_ok(port) {
    log::info!("Using an existing server on port {port}; this shell does not own it");
    if let Some(state) = app.try_state::<ShellState>() {
      if let Ok(mut guard) = state.owns_server.lock() {
        *guard = false;
      }
    }
  } else {
    if !exe_dir.join(sidecar::SIDECAR_FILENAME).exists() {
      log::error!(
        "{} was not found beside the application",
        sidecar::SIDECAR_FILENAME
      );
      return;
    }
    if !spawn_owned_server(&app, port) {
      log::error!("The RTWiki server did not start in time");
      return;
    }
    let handle = app.clone();
    std::thread::spawn(move || watch_owned_server(handle));
  }
}
/// Waits until the backend is really serving. In embedded mode the startup
/// slot is authoritative (it is published only after the listener bound), so
/// this waits on the slot and then does one `/health` probe instead of polling
/// every 50 ms; sidecar mode keeps the original `/health`-only poll.
fn wait_for_backend_ready(app: &AppHandle, port: u16, timeout: Duration) -> Result<(), String> {
  let deadline = Instant::now() + timeout;
  if !shell_backend_mode(app).uses_sidecar() {
    // Fast path when a result is already published; otherwise wait on the
    // slot's condvar instead of polling /health.
    let entry = backend_entry(app).or_else(|| {
      app
        .try_state::<ShellState>()
        .and_then(|state| state.backend.wait(timeout))
    });
    match entry {
      Some(BackendEntry::Failed(message)) => return Err(message),
      Some(BackendEntry::Running(_)) | Some(BackendEntry::Borrowed { .. }) => {
        // Published after the listener bound: one probe confirms it answers.
        if sidecar::health_ok(port) {
          return Ok(());
        }
      }
      // No slot yet (or no shell state), or the backend was stopped by a
      // racing quit: fall through to the bounded poll, exactly as before.
      None | Some(BackendEntry::Stopped) => {}
    }
  }
  while Instant::now() < deadline {
    if sidecar::health_ok(port) {
      return Ok(());
    }
    std::thread::sleep(Duration::from_millis(50));
  }
  Err(startup_timeout_message())
}

fn startup_timeout_message() -> String {
  "The RTWiki server did not start in time.\n\nCheck logs/rtwiki.log for details, then try again."
    .to_string()
}

/// Navigates the window to the app once the server is healthy and reveals it
/// only after the frontend confirms it rendered. Runs after the window exists.
pub(crate) fn navigate_and_reveal(app: AppHandle, browser_mode: bool, no_open: bool) {
  let port = shell_port(&app);
  // If the server never became healthy, show a clear message now that a window
  // exists — never leave the window hidden with no explanation.
  if let Err(message) = wait_for_backend_ready(&app, port, Duration::from_secs(10)) {
    fatal(&app, message);
  }

  let ui_app = app.clone();
  let _ = app.run_on_main_thread(move || {
    if browser_mode {
      if should_open_browser(browser_mode, no_open) {
        sidecar::open_in_browser(shell_port(&ui_app));
      } else {
        log::info!("Browser mode with --no-open: not opening the system browser");
      }
      return;
    }
    if let Some(window) = ui_app.get_webview_window("main") {
      if let Some(state) = ui_app.try_state::<ShellState>() {
        if let Some(saved) = geom::load(&state.paths.exe_dir) {
          geom::apply(&window, &saved);
        }
      }
      // The server is healthy now. Navigate to the real app; the window stays
      // hidden until the page-load handler confirms the app finished loading.
      let url: tauri::Url = match sidecar::base_url(shell_port(&ui_app)).parse() {
        Ok(url) => url,
        Err(err) => {
          log::error!("Invalid server URL: {err}");
          return;
        }
      };
      if let Err(err) = window.navigate(url) {
        log::error!("Failed to navigate to the app: {err}");
      }
    }
  });
  // Browser mode has no main window: the open decision above is the whole
  // job, so the reveal fallback is not armed at all.
  if !arms_reveal_fallback(browser_mode) {
    return;
  }

  // Fallback for the case where the frontend never calls `app_ready` (e.g. a
  // webview issue). It waits out the bounded timeout while polling
  // `window_revealed`, so a working `app_ready` ends it immediately instead of
  // racing the FOUC guard, and it only force-reveals once the server is
  // confirmed healthy — a connection-refused error page can never be shown.
  let fallback_app = app.clone();
  let fallback_port = shell_port(&app);
  std::thread::spawn(move || {
    let Some(state) = fallback_app.try_state::<ShellState>() else {
      return;
    };
    let revealed = wait_for_reveal(
      &state.window_revealed,
      FALLBACK_REVEAL_TIMEOUT,
      FALLBACK_REVEAL_POLL,
    );
    match fallback_reveal(revealed, || sidecar::health_ok(fallback_port)) {
      FallbackReveal::AlreadyRevealed => {}
      FallbackReveal::ForceReveal => reveal_main_window(&fallback_app),
      FallbackReveal::LeaveHidden => log::warn!(
        "Server never became healthy; leaving the window hidden rather than showing a connection error"
      ),
    }
  });
}

/// How long the reveal fallback waits for the frontend's `app_ready` before
/// force-showing the window: bounded, so a broken webview is never stuck
/// hidden forever.
const FALLBACK_REVEAL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the fallback re-checks `window_revealed` while it waits.
const FALLBACK_REVEAL_POLL: Duration = Duration::from_millis(100);

/// Whether the reveal fallback is armed: only a desktop launch has a main
/// window to reveal. Browser mode opens the system browser instead.
fn arms_reveal_fallback(browser_mode: bool) -> bool {
  !browser_mode
}

/// What the bounded reveal fallback does once its wait is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FallbackReveal {
  /// `app_ready` (or another reveal) already showed the window: never touch it
  /// again, which is exactly the FOUC guard `app_ready` owns.
  AlreadyRevealed,
  /// Nothing revealed it and the backend answers: force it visible so a
  /// webview that never calls `app_ready` is not stuck hidden.
  ForceReveal,
  /// Nothing revealed it and the backend does not answer: keep it hidden and
  /// log rather than show a connection error.
  LeaveHidden,
}

/// The fallback decision: an already-revealed window wins over everything, and
/// a forced reveal needs a healthy backend. `healthy` is a closure so it is
/// only probed when the window is still hidden.
fn fallback_reveal(revealed: bool, healthy: impl FnOnce() -> bool) -> FallbackReveal {
  if revealed {
    FallbackReveal::AlreadyRevealed
  } else if healthy() {
    FallbackReveal::ForceReveal
  } else {
    FallbackReveal::LeaveHidden
  }
}

/// Waits up to `timeout` for `revealed` to become true, polling every `poll`.
/// Returns true as soon as it is set, so a working `app_ready` ends the wait
/// immediately; the deadline keeps the wait bounded.
fn wait_for_reveal(revealed: &AtomicBool, timeout: Duration, poll: Duration) -> bool {
  let deadline = Instant::now() + timeout;
  loop {
    if revealed.load(Ordering::Acquire) {
      return true;
    }
    if Instant::now() >= deadline {
      return false;
    }
    std::thread::sleep(poll);
  }
}
/// Restarts the backend this shell owns on a new port. The frontend calls this
/// directly instead of writing a flag file. Guarded two ways: the port must be
/// a valid user port, and the shell must actually own the current server (a
/// borrowed server cannot be restarted). The capability system restricts this
/// command to the app's own loopback origin, so no window parameter is needed.
///
/// Embedded mode rebinds the Axum listener in place (no process restart, the
/// database stays open) and navigates the window to the new origin. On failure
/// the old port is rebound and the error says where RTWiki is still reachable.
#[tauri::command]
pub(crate) async fn restart_server(app: AppHandle, port: u16) -> Result<(), String> {
  log::info!("restart_server invoked for port {port}");
  if !(1024..=65535).contains(&port) {
    return Err("Port must be between 1024 and 65535".to_string());
  }
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  if state.backend_mode.uses_sidecar() {
    // Stopping and respawning the sidecar (plus its health poll) is blocking
    // process work: run it on a blocking thread, never on an async worker.
    let restart_app = app.clone();
    return tokio::task::spawn_blocking(move || restart_sidecar_server(&restart_app, port))
      .await
      .map_err(|err| format!("The server restart task failed: {err}"))?;
  }
  // The startup slot is a condvar wait of up to 10 s: park a blocking thread
  // instead of an async worker. The listener restart below stays async.
  let slot = Arc::clone(&state.backend);
  let entry = tokio::task::spawn_blocking(move || slot.wait(Duration::from_secs(10)))
    .await
    .map_err(|err| format!("The backend startup wait failed: {err}"))?
    .ok_or_else(|| "The RTWiki server is still starting".to_string())?;
  match entry {
    BackendEntry::Running(backend) => {
      let bound = backend
        .restart_on_port(port, LISTENER_DRAIN_TIMEOUT)
        .await
        .map_err(|err| err.to_string())?;
      if let Some(state) = app.try_state::<ShellState>() {
        if let Ok(mut guard) = state.port.lock() {
          *guard = bound;
        }
      }
      // Reload the WebView on the new origin. The frontend also navigates
      // after its own health check; doing it here covers a frontend that did
      // not, and both target the same URL.
      if let Some(window) = main_window(&app) {
        match loopback_url(bound).parse() {
          Ok(url) => {
            if let Err(err) = window.navigate(url) {
              log::error!("Failed to navigate to the restarted server: {err}");
            }
          }
          Err(err) => log::error!("Invalid restarted server URL: {err}"),
        }
      }
      Ok(())
    }
    BackendEntry::Borrowed { .. } => {
      Err("This server was started elsewhere and cannot be restarted here".to_string())
    }
    BackendEntry::Failed(message) => Err(format!("The RTWiki server is not running: {message}")),
    BackendEntry::Stopped => Err("The RTWiki server is not running".to_string()),
  }
}

/// Rollback path: stop the owned sidecar and spawn a replacement on `port`.
fn restart_sidecar_server(app: &AppHandle, port: u16) -> Result<(), String> {
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  let owns = *state.owns_server.lock().map_err(|e| e.to_string())?;
  if !owns {
    return Err("This server was started elsewhere and cannot be restarted here".to_string());
  }

  // Stop the current owned server within a bounded budget.
  let old_port = *state.port.lock().map_err(|e| e.to_string())?;
  if let Some(mut child) = take_child_from_state(&state) {
    let _ = sidecar::shutdown_sidecar(&mut child, old_port);
  }
  *state.owns_server.lock().map_err(|e| e.to_string())? = false;

  // Spawn the replacement on the new port and re-establish ownership.
  if !spawn_owned_server(app, port) {
    return Err("The server did not become healthy on the new port".to_string());
  }
  log::info!("Server restarted on port {port}");
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::super::lifecycle::BACKEND_STARTUP_QUIT_GRACE;
  use super::*;
  use std::sync::Arc;
  use std::thread;
  use std::time::{Duration, Instant};

  /// A startup that finishes while quitting must publish, because the quit
  /// path is waiting on the slot (up to the startup grace), not on this
  /// thread. The slot here is controlled by the test: the waiter blocks, then
  /// the quit path settles it, and the waiter must return long before the
  /// grace expires.
  #[test]
  fn a_startup_finishing_while_quitting_settles_the_slot_without_the_grace() {
    let slot = Arc::new(BackendSlot::new());
    let waiter = {
      let slot = Arc::clone(&slot);
      thread::spawn(move || {
        let started = Instant::now();
        let entry = slot.wait(BACKEND_STARTUP_QUIT_GRACE);
        (entry, started.elapsed())
      })
    };
    // Let the waiter enter `wait`, so the measurement is the wakeup itself.
    thread::sleep(Duration::from_millis(100));
    // A start that failed has no backend to shut down; the entry is still
    // published so the quit path stops waiting.
    publish_startup_while_quitting(
      &slot,
      BackendEntry::Failed("start failed".to_string()),
      |_| unreachable!("a failed start has no backend to shut down"),
    );
    let (entry, elapsed) = waiter.join().expect("waiter thread joins");
    assert!(matches!(entry, Some(BackendEntry::Failed(_))));
    assert!(
      elapsed < Duration::from_secs(2),
      "the quit path must return on the publication, not wait the \
       {BACKEND_STARTUP_QUIT_GRACE:?} startup grace (waited {elapsed:?})"
    );
  }

  /// The stopped entry is what wakes a quit that raced a successful startup:
  /// the waiter returns `Stopped` promptly instead of timing out.
  #[test]
  fn publishing_stopped_wakes_the_graceful_waiter() {
    let slot = Arc::new(BackendSlot::new());
    let waiter = {
      let slot = Arc::clone(&slot);
      thread::spawn(move || {
        let started = Instant::now();
        let entry = slot.wait(BACKEND_STARTUP_QUIT_GRACE);
        (entry, started.elapsed())
      })
    };
    thread::sleep(Duration::from_millis(100));
    slot.publish(BackendEntry::Stopped);
    let (entry, elapsed) = waiter.join().expect("waiter thread joins");
    assert!(matches!(entry, Some(BackendEntry::Stopped)));
    assert!(
      elapsed < Duration::from_secs(2),
      "a stopped backend must wake the waiter, not leave it in the grace \
       (waited {elapsed:?})"
    );
  }

  /// The Running branch of the startup-while-quitting publication: a
  /// deferred shutdown keeps the backend published (the quit path applies the
  /// restore gate), while a completed or failed one publishes `Stopped`. A
  /// real `BackendEntry::Running` needs a live server, so the test covers the
  /// pure branch decision the publication uses.
  #[test]
  fn a_started_backend_is_stopped_unless_its_shutdown_was_deferred() {
    use crate::shell::lifecycle::ShutdownStage;

    assert_eq!(
      startup_quit_settlement(&ShutdownOutcome::Deferred {
        restore_in_progress: true
      }),
      StartupQuitSettlement::KeepRunning,
      "a deferred shutdown must keep the backend for the quit path's restore gate"
    );
    assert_eq!(
      startup_quit_settlement(&ShutdownOutcome::Ok {
        full_save_ok: Some(true)
      }),
      StartupQuitSettlement::Stopped
    );
    assert_eq!(
      startup_quit_settlement(&ShutdownOutcome::Failed {
        stage: ShutdownStage::Database,
        error: "checkpoint failed".to_string(),
        full_save_ok: Some(false),
      }),
      StartupQuitSettlement::Stopped
    );
  }

  /// `app_ready` owns the reveal: once `window_revealed` is set the fallback
  /// must exit at once, and its decision must not even probe the backend.
  #[test]
  fn an_already_revealed_window_ends_the_fallback_without_a_force_reveal() {
    let revealed = AtomicBool::new(true);
    let started = Instant::now();
    assert!(wait_for_reveal(
      &revealed,
      Duration::from_secs(5),
      Duration::from_millis(10)
    ));
    assert!(
      started.elapsed() < Duration::from_secs(1),
      "an already-revealed window must not be waited on"
    );
    assert_eq!(
      fallback_reveal(true, || panic!(
        "health must not be probed once app_ready won"
      )),
      FallbackReveal::AlreadyRevealed
    );
  }

  /// A reveal that lands during the wait (the normal `app_ready` race) wakes
  /// the fallback promptly instead of leaving it to the timeout.
  #[test]
  fn a_late_app_ready_wakes_the_fallback() {
    let revealed = Arc::new(AtomicBool::new(false));
    let waiter = {
      let revealed = Arc::clone(&revealed);
      thread::spawn(move || {
        wait_for_reveal(&revealed, Duration::from_secs(5), Duration::from_millis(10))
      })
    };
    thread::sleep(Duration::from_millis(100));
    revealed.store(true, Ordering::Release);
    assert!(waiter.join().expect("waiter thread joins"));
  }

  /// The wait is bounded: with nothing revealed it returns false at the
  /// deadline, and the fallback then only force-reveals a healthy backend.
  #[test]
  fn the_fallback_wait_is_bounded_and_decides_from_health() {
    let revealed = AtomicBool::new(false);
    let started = Instant::now();
    assert!(!wait_for_reveal(
      &revealed,
      Duration::from_millis(150),
      Duration::from_millis(10)
    ));
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(150), "{elapsed:?}");
    assert!(
      elapsed < Duration::from_secs(5),
      "bounded, not a hang: {elapsed:?}"
    );

    assert_eq!(fallback_reveal(false, || true), FallbackReveal::ForceReveal);
    assert_eq!(
      fallback_reveal(false, || false),
      FallbackReveal::LeaveHidden
    );
  }

  /// Browser mode has no main window: the reveal fallback is not armed, so no
  /// thread is spawned for it (the browser open decision is separate).
  #[test]
  fn browser_mode_arms_no_reveal_fallback() {
    assert!(!arms_reveal_fallback(true));
    assert!(arms_reveal_fallback(false));
  }

  /// `backend:stopped` tells the UI the backend is gone; a deferred shutdown
  /// stopped nothing, so it must not be announced. Every other outcome did
  /// stop it and is announced exactly once (one emit site in the watcher).
  #[test]
  fn a_deferred_http_shutdown_is_not_announced_as_stopped() {
    use crate::shell::lifecycle::ShutdownStage;

    assert!(
      !emits_backend_stopped(&ShutdownOutcome::Deferred {
        restore_in_progress: true
      }),
      "a deferred shutdown leaves the backend serving"
    );
    assert!(emits_backend_stopped(&ShutdownOutcome::Ok {
      full_save_ok: Some(true)
    }));
    assert!(emits_backend_stopped(&ShutdownOutcome::Failed {
      stage: ShutdownStage::Database,
      error: "close failed".to_string(),
      full_save_ok: None,
    }));
  }
}
