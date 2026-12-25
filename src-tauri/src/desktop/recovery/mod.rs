//! Startup recovery for an interrupted or ambiguous restore (P2.1).
//!
//! The backend refuses to start when restore state is not settled. The shell
//! then asks the user with a native two-step dialog and runs the recovery
//! through the backup service.
//!
//! The dialogs are non-blocking (`show_with_result`): the answer comes back
//! through a channel that this startup thread waits on, so the UI thread is
//! never parked.
//!
//! The control loop is generic over a [`RecoveryPrompts`] and a
//! [`RecoveryActions`] seam: the native dialogs and the real backup service
//! are the production implementations, while unit tests script both without a
//! window and without the running application's database.

mod prompts;
#[cfg(test)]
mod tests;

use super::state::ShellState;
use crate::core::logging::{LogContext, Logger};
use crate::features::backup::restore_service::{
  assess_restore_leftovers, reconcile_startup, recorded_recovery, recorded_recovery_for,
  recover_recorded_database, RestoreLeftover, StartupDecision,
};
use prompts::{describe, file_name, NativePrompts};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// The ways out of an interrupted restore. The two recovery entries run the
/// same recorded recovery; they stay distinct because that is the dialog the
/// user knows, and each is labelled for what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecoveryChoice {
  Recover,
  RestorePrevious,
  Quit,
}

pub(super) trait RecoveryPrompts {
  fn choice(&self, message: &str) -> RecoveryChoice;
  /// The one confirmation required before either recovery choice runs.
  fn confirm_recovery(&self) -> bool;
  fn notice(&self, message: &str);
}

/// Recovery actions. Production delegates to the recorded-artifact recovery
/// (control ledger + manifest + Backup API destination restore) for exactly the
/// operation the dialog showed. `None` means no recorded operation exists: the
/// action reports that and never authorizes a selection.
pub(super) trait RecoveryActions {
  fn recover(&self, operation_id: Option<&str>) -> Result<Option<PathBuf>, String>;
}

struct ShellRecoveryLogger;

impl Logger for ShellRecoveryLogger {
  fn info(&self, message: &str, _context: LogContext<'_>) {
    log::info!("{message}");
  }
  fn warn(&self, message: &str, _context: LogContext<'_>) {
    log::warn!("{message}");
  }
  fn error(&self, message: &str, _context: LogContext<'_>) {
    log::error!("{message}");
  }
}

struct ShellActions<'a> {
  data_dir: &'a Path,
  logger: &'a dyn Logger,
}

impl RecoveryActions for ShellActions<'_> {
  fn recover(&self, operation_id: Option<&str>) -> Result<Option<PathBuf>, String> {
    match operation_id {
      Some(operation_id) => {
        recover_recorded_database(self.data_dir, operation_id, self.logger).map(Some)
      }
      None => Ok(None),
    }
  }
}

/// The control loop, separated from the native dialogs and the real service
/// so every branch can be driven headlessly. Returns false when the process
/// should quit instead of starting.
fn resolve_restore_recovery_loop(
  data_dir: &Path,
  prompts: &dyn RecoveryPrompts,
  actions: &dyn RecoveryActions,
) -> bool {
  loop {
    let leftover = assess_restore_leftovers(data_dir);
    let leftover_refuses = leftover
      .as_ref()
      .is_some_and(RestoreLeftover::refuses_startup);
    let decision = reconcile_startup(data_dir);
    let recovery_reason = match &decision {
      StartupDecision::RecoveryRequired { detail, .. } => Some(detail.as_str()),
      _ => None,
    };
    if !leftover_refuses && recovery_reason.is_none() {
      return true;
    }
    // The operation startup refused on, or - when only leftover files refuse -
    // the one authoritative selection. This plan is what the dialog shows and
    // its id is what execution receives; nothing below selects again.
    let recorded = match &decision {
      StartupDecision::RecoveryRequired {
        operation_id: Some(operation_id),
        ..
      } => recorded_recovery_for(data_dir, operation_id).map(Some),
      _ => recorded_recovery(data_dir),
    };
    match prompts.choice(&describe(leftover.as_ref(), recovery_reason, &recorded)) {
      RecoveryChoice::Quit => return false,
      // Both recovery entries run the same recorded recovery, so one rule
      // covers both: explicit confirmation first, then the single action.
      RecoveryChoice::Recover | RecoveryChoice::RestorePrevious => {
        if !prompts.confirm_recovery() {
          continue;
        }
        let operation_id = match &recorded {
          Ok(Some(plan)) => Some(plan.operation_id.as_str()),
          Ok(None) => None,
          Err(detail) => {
            prompts.notice(&format!(
              "The recorded database was not recovered: {detail}"
            ));
            continue;
          }
        };
        match actions.recover(operation_id) {
          Ok(Some(restored)) => {
            // The decision that led here is stale by definition after a
            // recovery: reconcile again before claiming the state is settled.
            match reconcile_startup(data_dir) {
              StartupDecision::RecoveryRequired { detail, .. }
              | StartupDecision::FailClosed { detail } => {
                prompts.notice(&format!(
                  "Recovered {} but the restore state is still not settled: {detail}",
                  file_name(&restored)
                ));
              }
              _ => {
                prompts.notice(&format!(
                  "Recovered {}. RTWiki will start with it.",
                  file_name(&restored)
                ));
                return true;
              }
            }
          }
          Ok(None) => prompts.notice(
            "There is no recorded restore to recover. Keep the preserved files and recover them manually.",
          ),
          Err(error) => {
            prompts.notice(&format!("The recorded database was not recovered: {error}"))
          }
        }
      }
    }
  }
}

/// Runs the startup recovery dialog when a restore left a state startup
/// refuses. Returns false when the process should quit instead of starting.
pub(crate) fn resolve_restore_recovery(app: &AppHandle) -> bool {
  let Some(state) = app.try_state::<ShellState>() else {
    return true;
  };
  let data_dir = state.paths.data_dir.clone();
  let logger = ShellRecoveryLogger;
  let prompts = NativePrompts { app };
  let actions = ShellActions {
    data_dir: &data_dir,
    logger: &logger,
  };
  resolve_restore_recovery_loop(&data_dir, &prompts, &actions)
}
