//! Desktop shell exit, close-prompt, and restart lifecycle (`GC-C3`).
//!
//! All 5 legacy desktop latches (`QUIT_GATE`, `EXIT_PERMITTED`, `quitting`,
//! `shutdown_done`, and deferral-reset) are retired. One persistent async exit
//! executor (`spawn_desktop_exit_executor`) observes `ShellState.shutdown_intent`
//! and executes the exact `ShutdownAction` carried by the settled `Finished`
//! outcome (`app.exit(0)` for `Quit`, `app.request_restart()` for `Restart`).

pub(crate) mod exit_policy;
#[cfg(test)]
mod tests;

use super::state::{BackendEntry, BackendSlot, ClosePromptClaim, ShellState};
use super::window::{cached_close_behavior, save_geometry};
use crate::core::shutdown_intent::{CommittedExit, ShutdownAction, ShutdownIntent};
use crate::shell::lifecycle::{Lifecycle, ShutdownWait, StartupRecoveryGate};
use exit_policy::{
  decide_window_close, exit_action_for_code, should_prevent_exit, WindowCloseDecision,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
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
/// Event carrying a backend failure to the frontend.
pub(crate) const BACKEND_ERROR_EVENT: &str = "backend:error";
/// Event emitted after an HTTP-requested shutdown (restore or /api/shutdown).
pub(crate) const BACKEND_STOPPED_EVENT: &str = "backend:stopped";

/// Emit an event to the frontend and log the message.
pub(crate) fn report_error(app: &AppHandle, message: &str) {
  log::error!("{}", message);
  let _ = app.emit(BACKEND_ERROR_EVENT, message.to_string());
}

/// Requests an application quit on the shared upgrade-only `ShutdownIntent`.
/// Idempotent across tray Quit, close dialog, `CloseBehavior::Quit`, and OS
/// `ExitRequested`.
pub(crate) fn quit_app(app: &AppHandle) {
  request_exit_action(app, ShutdownAction::Quit, "quit");
}

/// Requests an application restart on the shared upgrade-only `ShutdownIntent`.
/// `app.request_restart()` is invoked by the persistent exit executor ONLY
/// after sequence-matched `Finished(Restart)` (`NF15`).
#[allow(dead_code)]
pub(crate) fn request_restart_app(app: &AppHandle) {
  request_exit_action(app, ShutdownAction::Restart, "restart");
}

fn request_exit_action(app: &AppHandle, action: ShutdownAction, reason: &str) {
  let Some(state) = app.try_state::<ShellState>() else {
    log::warn!("Exit action ({action:?}, {reason}) with no shell state");
    return;
  };
  // Capture final window geometry BEFORE recording exit intent so the
  // coordinator cannot flush and seal `GeometrySaver` first (`M-01`).
  if action.is_exit_action() {
    save_geometry(app);
  }
  let snap = state.shutdown_intent.request(action);
  log::info!(
    "Desktop exit intent recorded ({reason}): requested={action:?}, effective={:?}, seq={}",
    snap.action,
    snap.sequence
  );
}

/// Spawns the single persistent desktop exit executor task for the lifetime of
/// the Tauri app (`GC-C3`).
///
/// - Ignores `ShutdownAction::StopServer` (which stops only the backend and
///   emits `backend:stopped` while leaving the desktop shell open).
/// - On `Quit` or `Restart`, holds with no deadline while startup recovery is
///   active, saves best-effort geometry, awaits `BackendSlot` settlement on a
///   blocking thread (`R8-1`, `R9-F9`), awaits sequence-matched `Finished` on
///   the coordinator (or commits zero-resource exit for `Borrowed`/`Stopped`/
///   `Failed`), and executes the exact action carried by the terminal outcome.
pub(crate) fn spawn_desktop_exit_executor(app: AppHandle) {
  tauri::async_runtime::spawn(async move {
    let Some(state) = app.try_state::<ShellState>() else {
      return;
    };
    let intent = Arc::clone(&state.shutdown_intent);
    let recovery = Arc::clone(&state.startup_recovery);
    let backend_slot = Arc::clone(&state.backend);
    let app_for_geom = app.clone();
    let final_exit = run_desktop_exit_executor(intent, recovery, backend_slot, move || {
      save_geometry(&app_for_geom);
    })
    .await;

    // Execute the exact action and exit code carried by the settled outcome
    // (never re-read `intent` after `Finished`). Sole production call site for
    // `app.request_restart()` (`M-03`) and `app.exit(...)` (`F1`). Never exit
    // when settlement failed (`C-01`/`C-02`/`F3`).
    match final_exit {
      Some(CommittedExit {
        action: ShutdownAction::Restart,
        ..
      }) => {
        log::info!("Requesting Tauri restart after verified Finished(Restart)");
        app.request_restart();
      }
      Some(CommittedExit { exit_code, .. }) => {
        log::info!("Exiting Tauri application after verified Finished(Quit) (code={exit_code})");
        app.exit(exit_code);
      }
      None => {
        report_error(
          &app,
          "Shutdown did not settle cleanly; keeping application open to protect owned resources.",
        );
      }
    }
  });
}

/// Core async state machine for [`spawn_desktop_exit_executor`], extracted so
/// its ordering invariants are directly unit-testable without a Tauri runtime.
/// Returns `None` if settlement failed abnormally (`C-01`/`C-02`) so the caller
/// never exits while owned resources remain unsettled.
pub(super) async fn run_desktop_exit_executor(
  intent: Arc<ShutdownIntent>,
  recovery: Arc<StartupRecoveryGate>,
  backend_slot: Arc<BackendSlot>,
  on_save_geometry: impl FnOnce() + Send + 'static,
) -> Option<CommittedExit> {
  // Wait until an exit action (`Quit` or `Restart`) is requested.
  let (requested_action, requested_seq) = {
    let mut snap = intent.snapshot();
    loop {
      if let Some(action) = snap.action.filter(|a| a.is_exit_action()) {
        break (action, snap.sequence);
      }
      snap = intent.wait_for_change(snap.sequence).await;
    }
  };

  // Never close resources or exit while startup recovery is active (no deadline).
  if recovery.is_active() {
    log::info!("Desktop exit waiting for active startup recovery dialog to settle");
    recovery.wait_ended().await;
  }

  // Best-effort post-recovery geometry capture before the DB closes.
  on_save_geometry();

  // Await startup publication on a blocking thread so we never block an
  // async worker (`R9-F9`) and never authorize exit while startup owns live
  // resources (`R8-1`, `C-02`). Never treat a failed wait task as `Stopped`.
  let entry = match tokio::task::spawn_blocking(move || backend_slot.wait_unbounded()).await {
    Ok(entry) => entry,
    Err(err) => {
      log::error!("Desktop exit startup-slot wait task failed: {err}");
      return None;
    }
  };

  let committed = match entry {
    BackendEntry::Running(backend) => {
      // Wait for sequence-matched `Finished(Quit | Restart)` from the
      // persistent coordinator (never relying on `wait_for_any_finished`,
      // which returns on `StopServer`).
      loop {
        match backend
          .wait_for_finished(
            requested_action,
            requested_seq,
            Lifecycle::default_shutdown_deadline(),
          )
          .await
        {
          ShutdownWait::Finished(outcome) => {
            log::info!(
              "Desktop exit settled: action={:?}, exit_class={:?}, code={}, full_save_ok={:?}",
              outcome.action,
              outcome.exit_class,
              outcome.exit_code,
              outcome.full_save_ok
            );
            break Some(CommittedExit {
              action: outcome.action,
              sequence: outcome.handled_sequence,
              exit_code: outcome.exit_code,
            });
          }
          ShutdownWait::TimedOut => {
            log::info!("Desktop exit still pending backend settlement; continuing wait");
          }
          ShutdownWait::CoordinatorFailed(detail) => {
            log::error!(
              "Desktop exit halted: shutdown coordinator failed without settling resources ({detail})"
            );
            break None;
          }
        }
      }
    }
    BackendEntry::FailedCoordinatorOwned { message, lifecycle } => {
      log::warn!("Desktop exit awaiting coordinator-owned startup failure settlement: {message}");
      loop {
        match lifecycle
          .wait_for_finished(
            requested_action,
            requested_seq,
            Lifecycle::default_shutdown_deadline(),
          )
          .await
        {
          ShutdownWait::Finished(outcome) => {
            break Some(CommittedExit {
              action: outcome.action,
              sequence: outcome.handled_sequence,
              exit_code: outcome.exit_code,
            });
          }
          ShutdownWait::TimedOut => {
            log::info!("Desktop exit still pending coordinator-owned startup failure");
          }
          ShutdownWait::CoordinatorFailed(detail) => {
            log::error!("Desktop exit halted: startup-failure coordinator failed ({detail})");
            break None;
          }
        }
      }
    }
    BackendEntry::FailedUnsettled { message, .. } => {
      log::error!(
        "Desktop exit halted: startup failure retains unsettled owned resources ({message})"
      );
      None
    }
    BackendEntry::Borrowed { url } => {
      log::info!("Desktop exit with borrowed server at {url}; committing shell-only exit");
      Some(intent.commit_exit_action().unwrap_or(CommittedExit {
        action: requested_action,
        sequence: requested_seq,
        exit_code: if intent.is_fatal() { 1 } else { 0 },
      }))
    }
    BackendEntry::FailedSettled(message) => {
      log::warn!("Desktop exit after settled startup failure: {message}");
      Some(intent.commit_exit_action().unwrap_or(CommittedExit {
        action: requested_action,
        sequence: requested_seq,
        exit_code: if intent.is_fatal() { 1 } else { 0 },
      }))
    }
    BackendEntry::Stopped => {
      log::info!("Desktop exit after settled backend stop");
      Some(intent.commit_exit_action().unwrap_or(CommittedExit {
        action: requested_action,
        sequence: requested_seq,
        exit_code: if intent.is_fatal() { 1 } else { 0 },
      }))
    }
  }?;

  // If a non-blocking fatal dialog was registered (`F1`), wait for the user
  // to dismiss it (or for its sender to drop) AFTER resources have settled
  // and BEFORE calling `app.exit(committed.exit_code)`.
  if let Some(dialog_rx) = intent.take_fatal_dialog_waiter() {
    let _ = dialog_rx.await;
  }
  Some(committed)
}

/// Handles `RunEvent::ExitRequested { code, api, .. }` strictly via the 8-row
/// [`should_prevent_exit`] truth table (`F4`, `R9-F1`, `R10-H5`).
pub(crate) fn on_exit_requested(app: &AppHandle, code: Option<i32>, api: &tauri::ExitRequestApi) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let shutdown_state = state.effective_shutdown_state();
  let recovery_active = state.startup_recovery.is_active();
  let has_owned_work = state.has_owned_work();

  if should_prevent_exit(
    code,
    shutdown_state.as_ref(),
    recovery_active,
    has_owned_work,
  ) {
    api.prevent_exit();
    let action = exit_action_for_code(code);
    request_exit_action(app, action, "exit-requested");
  }
}

/// Claims the close prompt: a second press while a dialog is up is a
/// duplicate; an unanswered prompt past the grace is lost.
pub(crate) fn claim_close_prompt(open: &Mutex<Option<Instant>>) -> ClosePromptClaim {
  match open.lock() {
    Ok(mut guard) => {
      if guard
        .map(|at| at.elapsed() < CLOSE_PROMPT_GRACE)
        .unwrap_or(false)
      {
        ClosePromptClaim::Duplicate
      } else {
        *guard = Some(Instant::now());
        ClosePromptClaim::Granted
      }
    }
    Err(_) => ClosePromptClaim::Unavailable,
  }
}

/// Releases an unanswered prompt so the next close press is not treated as a
/// duplicate for the rest of the grace period.
pub(crate) fn release_close_prompt(open: &Mutex<Option<Instant>>) {
  if let Ok(mut guard) = open.lock() {
    *guard = None;
  }
}

/// Safety-net handler for `WindowEvent::CloseRequested`, reconciled against
/// `ShutdownIntent` via [`decide_window_close`] (Pre-C3 Gate #3).
pub(crate) fn handle_window_close_requested(
  app: &AppHandle,
  win: &WebviewWindow,
  api: &tauri::CloseRequestApi,
) {
  let behavior = cached_close_behavior(app);
  // Only suppress normal window close when an app exit (`Quit` or `Restart`)
  // is in progress — never when only `StopServer` has been requested/finished (`M-02`).
  let exit_in_progress = app
    .try_state::<ShellState>()
    .map(|s| {
      s.shutdown_intent
        .action()
        .is_some_and(|a| a.is_exit_action())
    })
    .unwrap_or(false);

  api.prevent_close();
  match decide_window_close(behavior, exit_in_progress) {
    WindowCloseDecision::SuppressPrompt => {
      log::info!("Window close prompt suppressed: application exit already in flight");
    }
    WindowCloseDecision::HideToTray => {
      save_geometry(app);
      let _ = win.hide();
    }
    WindowCloseDecision::RequestQuit => {
      quit_app(app);
    }
    WindowCloseDecision::PromptUser => {
      let state = app.try_state::<ShellState>();
      let ready = state
        .as_ref()
        .map(|s| s.close_prompt_signal.is_ready())
        .unwrap_or(false);
      let claim = match state.as_ref() {
        Some(s) => claim_close_prompt(&s.close_prompt_open),
        None => ClosePromptClaim::Unavailable,
      };
      match claim {
        ClosePromptClaim::Duplicate => {}
        ClosePromptClaim::Granted if ready && app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() => {}
        ClosePromptClaim::Granted => {
          let retry_app = app.clone();
          let retry_win = win.clone();
          std::thread::spawn(move || {
            let ready = retry_app
              .try_state::<ShellState>()
              .map(|s| {
                s.close_prompt_signal
                  .wait_timeout(CLOSE_PROMPT_READY_TIMEOUT)
              })
              .unwrap_or(false);
            // Recheck whether an app exit started while waiting (`M-02`).
            let exit_started = retry_app
              .try_state::<ShellState>()
              .map(|s| {
                s.shutdown_intent
                  .action()
                  .is_some_and(|a| a.is_exit_action())
              })
              .unwrap_or(false);
            if exit_started {
              if let Some(state) = retry_app.try_state::<ShellState>() {
                release_close_prompt(&state.close_prompt_open);
              }
              return;
            }
            if ready && retry_app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() {
              log::info!("Close dialog handshake completed on retry");
              return;
            }
            log::warn!("Close dialog handshake failed; hiding to tray");
            if let Some(state) = retry_app.try_state::<ShellState>() {
              release_close_prompt(&state.close_prompt_open);
            }
            save_geometry(&retry_app);
            let _ = retry_win.hide();
          });
        }
        ClosePromptClaim::Unavailable => {
          save_geometry(app);
          let _ = win.hide();
        }
      }
    }
  }
}

/// Records fatal quit intent (exit code `1`), claims the idempotent
/// non-blocking error dialog, and lets the persistent exit executor settle all
/// owned resources and await dialog dismissal before calling `app.exit(1)`
/// (`F1`). Never calls `blocking_show()`, `std::process::exit()`, or `park()`.
pub(crate) fn request_fatal_exit(app: &AppHandle, message: String) {
  let Some(state) = app.try_state::<ShellState>() else {
    log::error!("Fatal exit requested with no shell state: {message}");
    return;
  };
  let (snap, dialog_tx) = state.shutdown_intent.request_fatal_quit_with_dialog();
  log::error!(
    "Fatal desktop exit requested (seq={}, fatal={}, dialog_claimed={}): {message}",
    snap.sequence,
    snap.fatal,
    dialog_tx.is_some()
  );
  let Some(dialog_tx) = dialog_tx else {
    return;
  };
  let handle = app.clone();
  if let Err(err) = app.run_on_main_thread(move || {
    handle
      .dialog()
      .message(message)
      .title("RTWiki")
      .kind(MessageDialogKind::Error)
      .show(move |_| {
        let _ = dialog_tx.send(());
      });
  }) {
    log::warn!("Failed to dispatch non-blocking fatal dialog to main thread: {err}");
  }
}
