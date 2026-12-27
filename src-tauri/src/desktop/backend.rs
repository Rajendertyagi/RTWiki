use super::health::{base_url, health_ok};
use super::lifecycle::{quit_app, report_error, request_fatal_exit, BACKEND_STOPPED_EVENT};
use super::recovery::resolve_restore_recovery;
use super::state::{backend_entry, shell_port, BackendEntry, BackendSlot, ShellState};
use super::window::{refresh_close_behavior_from, resolve_close_behavior, reveal_main_window};
use crate::core::config::DEFAULT_HOST;
use crate::core::config::DEFAULT_PORT;
use crate::core::state::DesktopSettingsObserver;
use crate::features::settings::repo::DesktopSettings;
use crate::geom::{self, GeometryFlush, WindowState};
use crate::shell;
use crate::shell::backend::{
  BackendOptions, BackendStart, EmbeddedBackend, StartupFailure, StartupFailureOwnership,
};
use crate::shell::browser_mode::{open_in_browser, should_open_browser};
use crate::shell::lifecycle::{FlushShellSettings, Lifecycle, ShutdownWait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// How long the shell's final geometry flush may wait for the queued write.
/// The lifecycle additionally bounds it by the remaining pre-close budget.
const GEOMETRY_FLUSH_BUDGET: Duration = Duration::from_secs(2);

/// Starts the embedded backend. Runs in parallel with WebView2 window
/// creation so the slow window engine and the backend boot overlap. Never
/// shows a dialog: on failure it logs (and the slot carries the message), and
/// `navigate_and_reveal` (which runs after the window exists) shows a clear
/// message instead of leaving a hidden window.
pub(crate) fn start_server(app: AppHandle) {
  start_embedded_backend(app);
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
  // A crashed restore can leave the database in a state startup refuses.
  // Ask the user (native, non-blocking dialogs) before the backend starts.
  // The explicit startup state (H2) suspends the ordinary readiness timeout
  // while the question is open: recovery is bounded by its own dialog bound.
  let recovery = Arc::clone(&state.startup_recovery);
  recovery.begin();
  let recovered = resolve_restore_recovery(&app);
  recovery.end();
  if !recovered {
    log::info!("Restore recovery: the user chose to quit");
    // Published so the quit path does not wait out the startup grace for a
    // backend that will never start.
    state.backend.publish(BackendEntry::Stopped);
    quit_app(&app);
    return;
  }
  let paths = state.paths.clone();
  let port = state.port_override.unwrap_or(DEFAULT_PORT);
  let resolve_port_from_db = state.port_override.is_none();

  // The shell's settings hooks, built from the shared shell state:
  // - the flush barrier submits the final geometry revision before the DB
  //   worker closes during shutdown;
  // - the observer keeps the close-behaviour cache in step with a successful
  //   `PUT /api/settings/desktop`, so a native close never reads a stale
  //   startup value.
  let flush_shell_settings: FlushShellSettings = {
    let geometry = state.geometry.clone();
    Arc::new(move || {
      let geometry = geometry.clone();
      Box::pin(async move {
        match geometry.flush(GEOMETRY_FLUSH_BUDGET).await {
          GeometryFlush::Persisted => Ok(()),
          GeometryFlush::Skipped(reason) => Err(reason),
        }
      })
    })
  };
  let desktop_settings_observer: DesktopSettingsObserver = {
    let close_behavior = state.close_behavior.clone();
    Arc::new(move |settings: &DesktopSettings| {
      let mut cached = close_behavior
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
      *cached = resolve_close_behavior(*cached, Some(&settings.close_behavior));
    })
  };
  let options = BackendOptions {
    host: DEFAULT_HOST.to_string(),
    port,
    resolve_port_from_db,
    flush_shell_settings: Some(flush_shell_settings),
    desktop_settings_observer: Some(desktop_settings_observer),
    shutdown_intent: Some(Arc::clone(&state.shutdown_intent)),
    startup_recovery: Some(Arc::clone(&state.startup_recovery)),
    ..BackendOptions::default()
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
    Err(StartupFailure { error, ownership }) => {
      let message = error.to_string();
      let payload =
        super::restore_ipc::startup_recovery_payload_from_error(&error, &paths.data_dir);
      let mut payload_set = false;
      if let Some(state) = app.try_state::<ShellState>() {
        if let Ok(mut slot) = state.startup_recovery_payload.lock() {
          *slot = Some(payload);
          payload_set = true;
        }
      }
      if !payload_set {
        report_error(&app, &message);
      }
      match ownership {
        StartupFailureOwnership::Settled => BackendEntry::FailedSettled(message),
        StartupFailureOwnership::CoordinatorOwned(lifecycle) => {
          BackendEntry::FailedCoordinatorOwned { message, lifecycle }
        }
        StartupFailureOwnership::Unsettled(resources) => BackendEntry::FailedUnsettled {
          message,
          resources: Arc::new(Mutex::new(Some(*resources))),
        },
      }
    }
  };

  // The embedded backend now owns the database worker: attach the geometry
  // writer to it and refresh the close-behaviour cache before the result is
  // published. A borrowed or failed start has no worker, so shell settings
  // are never written into another instance's database.
  if let BackendEntry::Running(backend) = &entry {
    if let Some(state) = app.try_state::<ShellState>() {
      let geometry = state.geometry.clone();
      let worker = backend.database();
      tauri::async_runtime::block_on(geometry.attach(worker.clone()));
      let behavior = tauri::async_runtime::block_on(refresh_close_behavior_from(&app, &worker));
      log::info!("Close behaviour after startup: {}", behavior.as_str());
    }
  }

  // A quit/restart intent that raced startup: settle owned resources before
  // publishing into `BackendSlot` (`GC-C1`, `R8-1`).
  let exit_requested = app
    .try_state::<ShellState>()
    .map(|state| {
      state
        .shutdown_intent
        .action()
        .is_some_and(|a| a.is_exit_action())
    })
    .unwrap_or(true);
  if exit_requested {
    if let Some(state) = app.try_state::<ShellState>() {
      publish_startup_while_quitting(&state.backend, entry, |backend| {
        log::info!("Backend finished starting while exit was requested; shutting it down");
        tauri::async_runtime::block_on(backend.shutdown(Lifecycle::default_shutdown_deadline()))
      });
    }
    return;
  }

  if let Some(state) = app.try_state::<ShellState>() {
    match &entry {
      BackendEntry::Running(backend) => {
        if let Ok(mut guard) = state.port.lock() {
          *guard = backend.current_port();
        }
        watch_embedded_shutdown(app.clone(), backend.clone());
      }
      BackendEntry::Borrowed { url } => {
        if let Some(borrowed_port) = tauri::Url::parse(url)
          .ok()
          .and_then(|parsed| parsed.port_or_known_default())
        {
          if let Ok(mut guard) = state.port.lock() {
            *guard = borrowed_port;
          }
        }
      }
      _ => {}
    }
    state.backend.publish(entry);
  }
}

/// The publication when an exit intent raced backend startup. The persistent
/// desktop exit executor is waiting on `BackendSlot` (`R8-1`), so every branch
/// must publish instead of returning silently:
///
/// - a completed shutdown publishes [`BackendEntry::Stopped`];
/// - a `TimedOut` wait (e.g. a restore still settling) keeps
///   [`BackendEntry::Running`] published so the exit executor continues waiting
///   for sequence-matched `Finished` and defers exit until settlement completes;
/// - a borrowed or failed start publishes itself.
fn publish_startup_while_quitting(
  slot: &BackendSlot,
  entry: BackendEntry,
  shutdown: impl FnOnce(&EmbeddedBackend) -> ShutdownWait,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupQuitSettlement {
  KeepRunning,
  Stopped,
}

fn startup_quit_settlement(wait: &ShutdownWait) -> StartupQuitSettlement {
  match wait {
    ShutdownWait::TimedOut | ShutdownWait::CoordinatorFailed(_) => {
      StartupQuitSettlement::KeepRunning
    }
    ShutdownWait::Finished(_) => StartupQuitSettlement::Stopped,
  }
}

/// Watches the persistent shutdown coordinator for UI notification only:
/// emits `backend:stopped` on the first `Finished` publication (including
/// `Finished(StopServer)`). Final process exit and `StopServer -> Quit/Restart`
/// delta upgrades are owned by `spawn_desktop_exit_executor` via
/// sequence-matched `wait_for_finished`, never by this watcher.
fn watch_embedded_shutdown(app: AppHandle, backend: Arc<EmbeddedBackend>) {
  tauri::async_runtime::spawn(async move {
    let outcome = backend.wait_for_shutdown().await;
    let action = outcome.action;
    log::info!(
      "Backend stopped ({:?}, {:?}, full save: {:?})",
      outcome.action,
      outcome.exit_class,
      outcome.full_save_ok
    );
    if emits_backend_stopped(&ShutdownWait::Finished(outcome)) {
      super::restore_ipc::latch_last_terminal_restore(&app, action);
      let _ = app.emit(BACKEND_STOPPED_EVENT, ());
    }
  });
}

fn emits_backend_stopped(wait: &ShutdownWait) -> bool {
  matches!(wait, ShutdownWait::Finished(_))
}

/// Waits until the backend is really serving. The startup slot is
/// authoritative (it is published only after the listener bound), so this
/// waits on the slot and then does one `/health` probe instead of polling
/// every 50 ms; the bounded poll remains the fallback for a missing slot.
fn wait_for_backend_ready(app: &AppHandle, timeout: Duration) -> Result<(), String> {
  let recovery = app
    .try_state::<ShellState>()
    .map(|state| Arc::clone(&state.startup_recovery));
  // H2: while a restore-recovery question is open, the ordinary readiness
  // timeout is suspended. The wait is still bounded by the recovery's own
  // dialog bound, which the state reports by settling.
  let suspend_while_recovering = |deadline: &mut Instant| {
    let Some(recovery) = &recovery else {
      return;
    };
    if !recovery.is_active() {
      return;
    }
    while recovery.is_active() {
      let _ = recovery.wait_settled(RECOVERY_WAIT_SLICE);
    }
    // The ordinary window restarts once recovery settles - never before.
    *deadline = suspended_deadline(*deadline, true, timeout);
  };
  let mut deadline = Instant::now() + timeout;
  suspend_while_recovering(&mut deadline);
  // Fast path when a result is already published; otherwise wait on the
  // slot's condvar instead of polling /health.
  let entry = backend_entry(app).or_else(|| {
    app
      .try_state::<ShellState>()
      .and_then(|state| state.backend.wait(timeout))
  });
  match entry {
    Some(ref failed) if failed.failure_message().is_some() => {
      return Err(failed.failure_message().unwrap_or_default().to_string());
    }
    Some(BackendEntry::Running(_)) | Some(BackendEntry::Borrowed { .. }) => {
      // Published after the listener bound (and after `ShellState.port` was
      // updated): one probe on the live port confirms it answers.
      if health_ok(shell_port(app)) {
        return Ok(());
      }
    }
    // No slot yet (or no shell state), or the backend was stopped by a
    // racing quit: fall through to the bounded poll.
    None | Some(_) => {}
  }
  loop {
    suspend_while_recovering(&mut deadline);
    if Instant::now() >= deadline {
      break;
    }
    if health_ok(shell_port(app)) {
      return Ok(());
    }
    std::thread::sleep(Duration::from_millis(50));
  }
  Err(startup_timeout_message())
}

/// The readiness deadline after one recovery check. An active recovery
/// restarts the ordinary window from now; an inactive one leaves the deadline
/// alone, so an idle wait still expires.
fn suspended_deadline(deadline: Instant, recovery_was_active: bool, timeout: Duration) -> Instant {
  if recovery_was_active {
    Instant::now() + timeout
  } else {
    deadline
  }
}

/// How long one suspension slice waits on the startup recovery state before
/// re-checking it (the state itself is signalled, so a settle wakes it at once).
const RECOVERY_WAIT_SLICE: Duration = Duration::from_secs(30);

fn startup_timeout_message() -> String {
  "The RTWiki server did not start in time.\n\nCheck logs/rtwiki.log for details, then try again."
    .to_string()
}

/// The saved window geometry, read through the backend's DB worker. `None`
/// when this shell does not own a running backend (borrowed, failed, still
/// starting) or the stored value is unusable. Blocks the calling background
/// thread, never the UI thread.
fn load_saved_geometry(app: &AppHandle) -> Option<WindowState> {
  let BackendEntry::Running(backend) = backend_entry(app)? else {
    return None;
  };
  let worker = backend.database();
  tauri::async_runtime::block_on(geom::load(&worker))
}

/// Navigates the window to the app once the server is healthy and reveals it
/// only after the frontend confirms it rendered. Runs after the window exists.
pub(crate) fn should_enter_startup_recovery(browser_mode: bool, has_payload: bool) -> bool {
  has_payload && !browser_mode
}

pub(crate) fn navigate_and_reveal(app: AppHandle, browser_mode: bool, no_open: bool) {
  // If the server never became healthy, check startup_recovery_payload AFTER
  // waiting so a concurrent StartupFailure on the backend thread is never
  // missed. Otherwise show a clear message and exit.
  let startup_recovery_mode = match wait_for_backend_ready(&app, Duration::from_secs(10)) {
    Ok(()) => false,
    Err(message) => {
      let has_payload = app.try_state::<ShellState>().is_some_and(|state| {
        state
          .startup_recovery_payload
          .lock()
          .unwrap_or_else(|poisoned| poisoned.into_inner())
          .is_some()
      });
      if should_enter_startup_recovery(browser_mode, has_payload) {
        true
      } else {
        request_fatal_exit(&app, message);
        return;
      }
    }
  };

  // Read the saved geometry HERE, on the startup/background thread, before the
  // main-thread closure: the read goes through the DB worker, and the UI
  // thread must never block on it. The value is moved into the closure.
  let saved_geometry = if browser_mode {
    None
  } else {
    load_saved_geometry(&app)
  };

  let ui_app = app.clone();
  let recovery_mode = startup_recovery_mode;
  let _ = app.run_on_main_thread(move || {
    if browser_mode {
      if should_open_browser(browser_mode, no_open) {
        open_in_browser(shell_port(&ui_app));
      } else {
        log::info!("Browser mode with --no-open: not opening the system browser");
      }
      return;
    }
    let fail_recovery = |reason: String| {
      if recovery_mode {
        let detail = ui_app
          .try_state::<ShellState>()
          .and_then(|state| {
            let mut slot = state
              .startup_recovery_payload
              .lock()
              .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.take().map(|payload| payload.detail)
          })
          .unwrap_or(reason);
        request_fatal_exit(&ui_app, detail);
      }
    };
    let Some(window) = ui_app.get_webview_window("main") else {
      fail_recovery("RTWiki could not open the recovery window.".to_string());
      return;
    };
    if let Some(saved) = &saved_geometry {
      geom::apply(&window, saved);
    }
    let url: tauri::Url = match if recovery_mode {
      "http://tauri.localhost/index.html".parse()
    } else {
      base_url(shell_port(&ui_app)).parse()
    } {
      Ok(url) => url,
      Err(err) => {
        log::error!("Invalid server URL: {err}");
        fail_recovery(format!("RTWiki could not open the recovery view ({err})."));
        return;
      }
    };
    if let Err(err) = window.navigate(url) {
      log::error!("Failed to navigate to the app: {err}");
      fail_recovery(format!("RTWiki could not open the recovery view ({err})."));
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
  // racing the FOUC guard. Recovery mode reveals even when backend health is
  // unavailable because the bundled placeholder page is local.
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
    let recovery_payload_present = state
      .startup_recovery_payload
      .lock()
      .ok()
      .is_some_and(|payload| payload.is_some());
    match fallback_reveal_decision(revealed, recovery_payload_present, || health_ok(fallback_port)) {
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
pub(crate) enum FallbackReveal {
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

pub(crate) fn fallback_reveal_decision(
  revealed: bool,
  recovery_payload_present: bool,
  healthy: impl FnOnce() -> bool,
) -> FallbackReveal {
  fallback_reveal(revealed, || recovery_payload_present || healthy())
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
#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::Arc;
  use std::thread;
  use std::time::{Duration, Instant};

  const STARTUP_WAIT_GRACE: Duration = Duration::from_secs(15);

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
        let entry = slot.wait(STARTUP_WAIT_GRACE);
        (entry, started.elapsed())
      })
    };
    // Let the waiter enter `wait`, so the measurement is the wakeup itself.
    thread::sleep(Duration::from_millis(100));
    // A start that failed has no backend to shut down; the entry is still
    // published so the quit path stops waiting.
    publish_startup_while_quitting(
      &slot,
      BackendEntry::FailedSettled("start failed".to_string()),
      |_| unreachable!("a failed start has no backend to shut down"),
    );
    let (entry, elapsed) = waiter.join().expect("waiter thread joins");
    assert!(matches!(entry, Some(BackendEntry::FailedSettled(_))));
    assert!(
      elapsed < Duration::from_secs(2),
      "the quit path must return on the publication, not wait the \
       {STARTUP_WAIT_GRACE:?} startup grace (waited {elapsed:?})"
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
        let entry = slot.wait(STARTUP_WAIT_GRACE);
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
    use crate::core::shutdown_intent::ShutdownAction;
    use crate::shell::lifecycle::{ShutdownExitClass, ShutdownOutcome};
    let finished = ShutdownWait::Finished(ShutdownOutcome {
      action: ShutdownAction::Quit,
      exit_class: ShutdownExitClass::Clean,
      handled_sequence: 1,
      exit_code: 0,
      full_save_ok: Some(true),
      detail: None,
    });
    assert_eq!(
      startup_quit_settlement(&ShutdownWait::TimedOut),
      StartupQuitSettlement::KeepRunning
    );
    assert_eq!(
      startup_quit_settlement(&finished),
      StartupQuitSettlement::Stopped
    );
  }

  /// H2, deterministic: an inactive recovery state never extends the
  /// readiness deadline (an ordinary start still times out), while an active
  /// one restarts the window once it settles.
  #[test]
  fn only_an_active_recovery_extends_the_readiness_deadline() {
    let expired = Instant::now() - Duration::from_secs(1);
    assert_eq!(
      suspended_deadline(expired, false, Duration::from_secs(10)),
      expired,
      "no recovery: the ordinary wait still expires"
    );
    let extended = suspended_deadline(expired, true, Duration::from_secs(10));
    assert!(
      extended > Instant::now(),
      "the window restarts after recovery settles"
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
    use crate::core::shutdown_intent::ShutdownAction;
    use crate::shell::lifecycle::{ShutdownExitClass, ShutdownOutcome};
    let finished = ShutdownWait::Finished(ShutdownOutcome {
      action: ShutdownAction::StopServer,
      exit_class: ShutdownExitClass::Clean,
      handled_sequence: 1,
      exit_code: 0,
      full_save_ok: Some(true),
      detail: None,
    });
    assert!(!emits_backend_stopped(&ShutdownWait::TimedOut));
    assert!(emits_backend_stopped(&finished));
  }
}
