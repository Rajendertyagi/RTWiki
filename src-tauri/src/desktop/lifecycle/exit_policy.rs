//! Pure exit and window-close policy for the desktop shell (`F4`, `R9-F1`,
//! `R10-H5`, Group C Commit C3).
//!
//! Kept free of `tauri::ExitRequestApi` and `WebviewWindow` so every row of
//! the 8-row `should_prevent_exit` truth table and every close-prompt
//! reconciliation rule is unit-tested directly.

use super::super::settings::CloseBehavior;
use crate::core::shutdown_intent::ShutdownAction;
use crate::shell::lifecycle::ShutdownState;

/// Authoritative 8-row `should_prevent_exit` truth table (`plan §9.2 Group C`).
///
/// Only the coordinator's published `ShutdownState`, Tauri's `ExitRequested`
/// `code`, `startup_recovery_active`, and deterministic `has_owned_work`
/// decide exit prevention — zero stale latches.
pub(crate) fn should_prevent_exit(
  event_code: Option<i32>,
  state: Option<&ShutdownState>,
  startup_recovery_active: bool,
  has_owned_work: bool,
) -> bool {
  // Row 2: startup recovery dialog active -> always prevent (no deadline).
  if startup_recovery_active {
    return true;
  }

  // Rows 1 & 4 (and any active/draining backend): unsettled owned resources
  // -> always prevent until settled.
  if has_owned_work {
    return true;
  }

  // Row 8: Tauri restart exit code (defense-in-depth only; authoritative
  // restart protection is enforced by calling `app.request_restart()` solely
  // from the settled exit executor after `Finished(Restart)` — `M-03`).
  if event_code == Some(tauri::RESTART_EXIT_CODE) {
    return !matches!(
      state,
      Some(ShutdownState::Finished(outcome)) if outcome.action == ShutdownAction::Restart
    );
  }

  // Row 5: non-zero fatal exit code (e.g. `Some(1)` after fatal dialog
  // dismissed and all owned resources settled) -> allow ONLY when the
  // coordinator/intent has committed fatal `Finished(Quit)` with a matching
  // exit code (`F1`). Never allow `None` or `Finished(StopServer)`.
  if let Some(code) = event_code.filter(|&c| c != 0) {
    return !matches!(
      state,
      Some(ShutdownState::Finished(outcome))
        if outcome.action == ShutdownAction::Quit && outcome.exit_code == code
    );
  }

  // Rows 3, 6, 7: ordinary exit (`None`) or programmatic `app.exit(0)`
  // (`Some(0)`):
  // - `Finished(Quit)` or `Finished(Restart)` -> allow (`false`).
  // - `Finished(StopServer)` (logger still open) or `None`/`Running`/`Pending`
  //   -> prevent (`true`) so shutdown upgrades to `Quit` first.
  !matches!(
    state,
    Some(ShutdownState::Finished(outcome)) if outcome.action.is_exit_action()
  )
}

/// Maps Tauri's `ExitRequested.code` to the `ShutdownAction` to request when
/// exit is prevented.
pub(crate) fn exit_action_for_code(event_code: Option<i32>) -> ShutdownAction {
  if event_code == Some(tauri::RESTART_EXIT_CODE) {
    ShutdownAction::Restart
  } else {
    ShutdownAction::Quit
  }
}

/// Pure decision for `WindowEvent::CloseRequested` reconciled against
/// `ShutdownIntent` (Pre-C3 Gate #3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowCloseDecision {
  /// A shutdown/quit/restart is already in flight: prevent close, suppress any
  /// close dialog, and do not duplicate shutdown.
  SuppressPrompt,
  /// Hide to tray without ever touching `ShutdownIntent`.
  HideToTray,
  /// Show the in-app close confirmation dialog without touching `ShutdownIntent`.
  PromptUser,
  /// Request `ShutdownAction::Quit` on `ShutdownIntent`.
  RequestQuit,
}

/// Decides how `WindowEvent::CloseRequested` should respond given the user's
/// configured [`CloseBehavior`] and whether an application exit (`Quit` or
/// `Restart`, **not** backend-only `StopServer`) is already in progress (`M-02`).
pub(crate) fn decide_window_close(
  behavior: CloseBehavior,
  exit_in_progress: bool,
) -> WindowCloseDecision {
  if exit_in_progress {
    return WindowCloseDecision::SuppressPrompt;
  }
  match behavior {
    CloseBehavior::Minimize => WindowCloseDecision::HideToTray,
    CloseBehavior::Ask => WindowCloseDecision::PromptUser,
    CloseBehavior::Quit => WindowCloseDecision::RequestQuit,
  }
}
