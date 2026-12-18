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
    log::info!("Graceful shutdown complete ({reason})");
    return true;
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
        ShutdownOutcome::Deferred {
          restore_in_progress,
        } => {
          log::warn!(
            "Graceful shutdown deferred: a restore is still running (restore in progress: {restore_in_progress})"
          );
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
  log::info!("Graceful shutdown complete ({reason})");
  completed
}

pub(crate) fn quit_app(app: &AppHandle) {
  if graceful_shutdown(app, "quit") {
    permit_exit();
    app.exit(0);
  } else {
    // The restore is still swapping files: exiting now could kill it mid-
    // swap. Stay open; the restore's own completion requests shutdown, and a
    // later quit attempt may run the sequence again.
    log::warn!(
      "Quit deferred: a restore is still running; RTWiki stays open to protect the database"
    );
    if let Some(state) = app.try_state::<ShellState>() {
      state.shutdown_done.store(false, Ordering::Release);
    }
  }
}

/// Set just before a programmatic exit, so the `ExitRequested` event that
/// `app.exit(…)` itself triggers is not prevented again (Tauri 2.12.7 emits
/// `ExitRequested` for programmatic exits too).
static EXIT_PERMITTED: AtomicBool = AtomicBool::new(false);

fn permit_exit() {
  EXIT_PERMITTED.store(true, Ordering::Release);
}

/// Handles `RunEvent::ExitRequested` (system shutdown, last window, or a
/// programmatic exit): prevent the exit, run the bounded shutdown away from
/// the event loop, then exit for real.
pub(crate) fn on_exit_requested(app: &AppHandle, api: &tauri::ExitRequestApi) {
  if EXIT_PERMITTED.load(Ordering::Acquire) {
    return;
  }
  api.prevent_exit();
  let app = app.clone();
  std::thread::spawn(move || {
    if graceful_shutdown(&app, "exit-requested") {
      permit_exit();
      app.exit(0);
    } else {
      // A restore is still running: do not exit under it. The restore's own
      // completion requests shutdown; a later exit attempt can retry.
      log::warn!(
        "Exit deferred: a restore is still running; RTWiki stays open to protect the database"
      );
      if let Some(state) = app.try_state::<ShellState>() {
        state.shutdown_done.store(false, Ordering::Release);
      }
    }
  });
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
