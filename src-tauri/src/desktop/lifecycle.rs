use super::state::{set_quitting, take_child_from_state, BackendEntry, ShellState};
use super::window::save_geometry;
use crate::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use crate::sidecar;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

/// Event emitted to the frontend when a window close needs confirmation.
/// Mirrored by the in-app close dialog in close-dialog.tsx.
pub(crate) const CLOSE_REQUEST_EVENT: &str = "rtwiki:close-request";

/// How long a close prompt may go unanswered before it is treated as lost and
/// the safe default (hide to tray) is applied. Prevents a dead close button.
pub(crate) const CLOSE_PROMPT_GRACE: Duration = Duration::from_secs(10);
/// How long a close press waits for the in-app dialog to signal readiness
/// before falling back to hiding to the tray.
pub(crate) const CLOSE_PROMPT_READY_TIMEOUT: Duration = Duration::from_millis(1500);
/// Event carrying a backend failure to the frontend. The old name was
/// `sidecar:error`; `src/web` has no listener for either name (checked), so
/// the rename is safe and the event now covers both process models.
pub(crate) const BACKEND_ERROR_EVENT: &str = "backend:error";
/// Event emitted when an owned backend exits unexpectedly.
pub(crate) const BACKEND_CRASHED_EVENT: &str = "backend:crashed";
/// Event emitted after an HTTP-requested shutdown (restore or /api/shutdown).
pub(crate) const BACKEND_STOPPED_EVENT: &str = "backend:stopped";

/// How long the quit path waits for a still-starting embedded backend before
/// giving up (its own thread then completes the shutdown when it finishes).
pub(crate) const BACKEND_STARTUP_QUIT_GRACE: Duration = Duration::from_secs(15);
/// Emit an event to the frontend and log the message.
/// The frontend may listen for `backend:error` to show actionable UI.
pub(crate) fn report_error(app: &AppHandle, message: &str) {
  log::error!("{}", message);
  // Tauri 2 uses `emit` instead of the deprecated `emit_all`
  let _ = app.emit(BACKEND_ERROR_EVENT, message.to_string());
}

/// Attempt to gracefully shutdown a child process; return Result to caller.
/// `shutdown_sidecar` already force-kills on budget expiry, so a false result
/// is reported but needs no second kill here.
fn try_shutdown_child(child: &mut Child, port: u16) -> Result<(), String> {
  match sidecar::shutdown_sidecar(child, port) {
    true => Ok(()),
    false => Err("Server did not exit within budget; it was force-stopped.".to_string()),
  }
}
/// Graceful shutdown, shared by every normal close path: window close, quit
/// menu and system shutdown (ExitRequested). Idempotent — the first caller wins.
///
/// Embedded backend (default): waits for a startup still in flight, then runs
/// the Phase 8 [`Lifecycle`] sequence (listener drain → full save → database
/// close → marker removal → logger close). Sidecar rollback mode keeps the
/// previous ownership story: the Job Object ties the child to this shell and a
/// borrowed server is never touched.
///
/// Returns false when the shutdown was deferred because a restore is still
/// swapping the database: the caller must then keep the process alive.
pub(crate) fn graceful_shutdown(app: &AppHandle, reason: &str) -> bool {
  let Some(state) = app.try_state::<ShellState>() else {
    log::warn!("Graceful shutdown ({reason}) with no shell state");
    return true;
  };
  if state
    .shutdown_done
    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
    .is_err()
  {
    return true;
  }
  log::info!("Graceful shutdown started ({reason})");
  set_quitting(&state);

  // Best-effort window position. Never blocks close (bounded DB timeout).
  save_geometry(app);
  log::info!("Graceful shutdown: window position saved");

  if state.backend_mode.uses_sidecar() {
    let owns = *state.owns_server.lock().unwrap_or_else(|e| e.into_inner());
    if owns {
      let port = *state.port.lock().unwrap_or_else(|e| e.into_inner());
      let child = take_child_from_state(&state);
      if let Some(mut child) = child {
        if let Err(e) = try_shutdown_child(&mut child, port) {
          report_error(app, &e);
        }
      } else {
        log::warn!("Owned server has no child handle; relying on the Job Object to stop it");
      }
      log::info!("Graceful shutdown: owned server stopped");
    } else {
      log::info!("Graceful shutdown: using a borrowed server; leaving it running");
    }
    return settle_graceful_shutdown(&state, true, reason);
  }

  let completed = match state.backend.wait(BACKEND_STARTUP_QUIT_GRACE) {
    Some(BackendEntry::Running(backend)) => {
      let outcome =
        tauri::async_runtime::block_on(backend.shutdown(Lifecycle::default_shutdown_deadline()));
      match outcome {
        ShutdownOutcome::Ok { full_save_ok } => {
          log::info!("Graceful shutdown: embedded backend stopped (full save: {full_save_ok:?})");
          true
        }
        ShutdownOutcome::Failed {
          stage,
          error,
          full_save_ok,
        } => {
          log::error!(
            "Graceful shutdown: embedded backend failed at {stage:?}: {error} (full save: {full_save_ok:?})"
          );
          true
        }
        ShutdownOutcome::Deferred { .. } => {
          // Reported by `settle_graceful_shutdown` (the backend's own logger
          // already records the restore detail); nothing was stopped.
          false
        }
      }
    }
    Some(BackendEntry::Borrowed { url }) => {
      log::info!("Graceful shutdown: using a borrowed server at {url}; leaving it running");
      true
    }
    Some(BackendEntry::Failed(message)) => {
      log::warn!("Graceful shutdown: the embedded backend did not start: {message}");
      true
    }
    Some(BackendEntry::Stopped) => {
      log::info!("Graceful shutdown: the embedded backend was stopped while starting");
      true
    }
    None => {
      log::warn!(
        "Graceful shutdown: the embedded backend was still starting; its thread completes the shutdown"
      );
      true
    }
  };
  settle_graceful_shutdown(&state, completed, reason)
}

/// The one place a shutdown attempt's result is worded: a deferred attempt is
/// never reported as complete, because the sequence still has to run later.
fn shutdown_message(completed: bool, reason: &str) -> String {
  if completed {
    format!("Graceful shutdown complete ({reason})")
  } else {
    format!("Graceful shutdown deferred ({reason})")
  }
}

/// Settles one shutdown attempt: logs its result and, on deferral, releases
/// the quit latch and the shutdown CAS so a later attempt runs the sequence
/// again. This is the single reset point for both flags; callers never reset
/// them themselves.
fn settle_graceful_shutdown(state: &ShellState, completed: bool, reason: &str) -> bool {
  if completed {
    log::info!("{}", shutdown_message(true, reason));
    return true;
  }
  log::warn!("{}", shutdown_message(false, reason));
  *state.quitting.lock().unwrap_or_else(|e| e.into_inner()) = false;
  state.shutdown_done.store(false, Ordering::Release);
  false
}

/// Serialises quit attempts so duplicate quit clicks, close commands and
/// `ExitRequested` events never run overlapping shutdowns: a second shutdown
/// would find the shutdown CAS already claimed, return at once and exit the
/// process underneath the first one.
struct QuitGate(AtomicBool);

impl QuitGate {
  const fn new() -> Self {
    Self(AtomicBool::new(false))
  }

  /// Claims the gate for one quit attempt; false while another is in flight.
  fn try_begin(&self) -> bool {
    self
      .0
      .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
      .is_ok()
  }

  /// Releases the gate after a deferred attempt so a later quit can retry.
  fn release(&self) {
    self.0.store(false, Ordering::Release);
  }
}

static QUIT_GATE: QuitGate = QuitGate::new();

/// What the quit worker does with a finished shutdown attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitDecision {
  /// The backend stopped: permit the exit and call `app.exit(0)`.
  Exit,
  /// A restore still holds the gate: stay open so the swap is never
  /// interrupted. `graceful_shutdown` already logged the deferral and reset
  /// its flags, and the gate is released for a later attempt.
  StayOpen,
}

/// The decision after one shutdown attempt: only a completed shutdown may
/// exit; a deferred one keeps RTWiki open.
fn quit_decision(completed: bool) -> QuitDecision {
  if completed {
    QuitDecision::Exit
  } else {
    QuitDecision::StayOpen
  }
}

/// One quit attempt against `gate`: `None` when another attempt is already in
/// flight (this request is ignored), otherwise the decision after `shutdown`
/// ran. A deferred attempt releases the gate so a later quit can retry.
fn run_quit_attempt(gate: &QuitGate, shutdown: impl FnOnce() -> bool) -> Option<QuitDecision> {
  if !gate.try_begin() {
    return None;
  }
  let decision = quit_decision(shutdown());
  if decision == QuitDecision::StayOpen {
    gate.release();
  }
  Some(decision)
}

/// The one quit path, shared by the tray menu, the close command,
/// `resolve_close_request` and `ExitRequested`: the bounded shutdown runs on a
/// background thread so the Windows message loop keeps pumping (it can wait up
/// to the startup grace plus the shutdown deadline), then the process exits or,
/// on deferral, stays open.
fn spawn_quit(app: &AppHandle, reason: &'static str) {
  let app = app.clone();
  std::thread::spawn(move || {
    let Some(decision) = run_quit_attempt(&QUIT_GATE, || graceful_shutdown(&app, reason)) else {
      log::info!("Quit already in progress; ignoring duplicate request ({reason})");
      return;
    };
    if decision == QuitDecision::Exit {
      permit_exit();
      app.exit(0);
    }
    // StayOpen: `graceful_shutdown` already logged the deferral and reset the
    // quit flags. The restore is still swapping files, so RTWiki stays open to
    // protect the database and a later quit attempt may retry.
  });
}

pub(crate) fn quit_app(app: &AppHandle) {
  spawn_quit(app, "quit");
}

/// Set just before a programmatic exit, so the `ExitRequested` event that
/// `app.exit(…)` itself triggers is not prevented again (Tauri 2.12.7 emits
/// `ExitRequested` for programmatic exits too).
static EXIT_PERMITTED: AtomicBool = AtomicBool::new(false);

fn permit_exit() {
  EXIT_PERMITTED.store(true, Ordering::Release);
}

/// Handles `RunEvent::ExitRequested` (system shutdown, last window, or a
/// programmatic exit): prevent the exit, then run the shared background quit.
pub(crate) fn on_exit_requested(app: &AppHandle, api: &tauri::ExitRequestApi) {
  if EXIT_PERMITTED.load(Ordering::Acquire) {
    return;
  }
  // Only this path has an `ExitRequestApi`; tray quit and the close command
  // never invent one.
  api.prevent_exit();
  spawn_quit(app, "exit-requested");
}

/// Show a blocking fatal dialog on the main thread and exit.
/// Use sparingly; prefer `report_error` so the UI can present actions.
pub(crate) fn fatal(app: &AppHandle, message: String) -> ! {
  let handle = app.clone();
  if handle
    .clone()
    .run_on_main_thread(move || {
      handle
        .dialog()
        .message(message)
        .title("RTWiki")
        .kind(MessageDialogKind::Error)
        .blocking_show();
      // Graceful exit only after the user has dismissed the dialog.
      permit_exit();
      handle.exit(1);
    })
    .is_err()
  {
    // The main thread is gone, so no dialog can be shown.
    std::process::exit(1);
  }
  // The main-thread closure owns shutdown. Park this worker so the process
  // stays alive until the dialog is dismissed and exit is processed. A timed
  // process::exit here would kill the dialog before it could be read.
  loop {
    std::thread::park();
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::config::RuntimePaths;
  use crate::desktop::state::{BackendSlot, ClosePromptSignal};
  use crate::shell::backend::BackendMode;
  use crate::sidecar::CloseBehavior;
  use std::sync::{Arc, Mutex};

  /// A shell state with the quit latch and the shutdown CAS both held, as
  /// they are while `graceful_shutdown` runs.
  fn quitting_state() -> ShellState {
    ShellState {
      paths: RuntimePaths::from_base(&std::env::temp_dir(), true),
      backend_mode: BackendMode::Embedded,
      backend: Arc::new(BackendSlot::new()),
      port: Mutex::new(0),
      owns_server: Mutex::new(false),
      job: Mutex::new(None),
      child: Mutex::new(None),
      quitting: Mutex::new(true),
      last_geometry_save: Mutex::new(std::time::Instant::now()),
      close_prompt_signal: ClosePromptSignal::new(),
      close_prompt_open: Mutex::new(None),
      window_revealed: AtomicBool::new(false),
      close_behavior: Mutex::new(CloseBehavior::Ask),
      shutdown_done: AtomicBool::new(true),
    }
  }

  /// A deferred shutdown (a restore still holds the gate) must release both
  /// latches, or the next quit attempt would return immediately and exit under
  /// the swap.
  #[test]
  fn a_deferred_shutdown_releases_the_quit_latch_and_the_shutdown_cas() {
    let state = quitting_state();
    assert!(!settle_graceful_shutdown(&state, false, "test"));
    assert!(
      !*state.quitting.lock().expect("quit lock"),
      "a deferred shutdown must reset quitting"
    );
    assert!(
      !state.shutdown_done.load(Ordering::SeqCst),
      "a later attempt must be able to run the sequence again"
    );
    // Retryable: the next graceful_shutdown claims the CAS again.
    assert!(
      state
        .shutdown_done
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok(),
      "the shutdown CAS must be claimable after a deferral"
    );
  }

  #[test]
  fn a_completed_shutdown_keeps_the_latches_set() {
    let state = quitting_state();
    assert!(settle_graceful_shutdown(&state, true, "test"));
    assert!(*state.quitting.lock().expect("quit lock"));
    assert!(state.shutdown_done.load(Ordering::SeqCst));
  }

  #[test]
  fn a_deferred_attempt_is_reported_as_deferred_not_complete() {
    let deferred = shutdown_message(false, "quit");
    assert_eq!(deferred, "Graceful shutdown deferred (quit)");
    assert!(
      !deferred.contains("complete"),
      "a deferred attempt must never be reported as complete"
    );
    assert_eq!(
      shutdown_message(true, "quit"),
      "Graceful shutdown complete (quit)"
    );
  }

  /// Only a completed shutdown may exit the process; a deferred one keeps
  /// RTWiki open under the restore.
  #[test]
  fn only_a_completed_shutdown_decides_to_exit() {
    assert_eq!(quit_decision(true), QuitDecision::Exit);
    assert_eq!(quit_decision(false), QuitDecision::StayOpen);
  }

  /// A deferred attempt must release the gate, or no later quit could ever
  /// retry and the app would be unquittable.
  #[test]
  fn a_deferred_attempt_releases_the_gate_for_a_later_retry() {
    let gate = QuitGate::new();
    assert_eq!(
      run_quit_attempt(&gate, || false),
      Some(QuitDecision::StayOpen)
    );
    assert_eq!(
      run_quit_attempt(&gate, || true),
      Some(QuitDecision::Exit),
      "the retry after a deferral must run"
    );
  }

  /// While one shutdown is in flight (here: it decided to exit and holds the
  /// gate), a duplicate quit must not run a second shutdown.
  #[test]
  fn the_gate_prevents_a_second_shutdown_from_starting() {
    let gate = QuitGate::new();
    assert_eq!(run_quit_attempt(&gate, || true), Some(QuitDecision::Exit));
    let mut second_ran = false;
    let second = run_quit_attempt(&gate, || {
      second_ran = true;
      true
    });
    assert_eq!(second, None, "a duplicate quit must be ignored");
    assert!(!second_ran, "the second shutdown must never start");
  }
}
