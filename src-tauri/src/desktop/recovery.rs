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
//! window or a database.

use super::state::ShellState;
use crate::core::logging::{LogContext, Logger};
use crate::features::backup::restore_service::{
  assess_restore_leftovers, reconcile_startup, recorded_recovery, recover_recorded_database,
  RestoreLeftover, StartupDecision,
};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{
  DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

/// The three ways out of an interrupted restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryChoice {
  Retry,
  RestorePrevious,
  Quit,
}

const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

const RECOVERY_TITLE: &str = "RTWiki - restore recovery";
const RETRY_LABEL: &str = "Retry recovery";
const RESTORE_PREVIOUS_LABEL: &str = "Restore previous database";
const QUIT_LABEL: &str = "Quit";
const CANCEL_LABEL: &str = "Cancel";

trait RecoveryPrompts {
  fn choice(&self, message: &str) -> RecoveryChoice;
  fn confirm_restore_previous(&self) -> bool;
  fn notice(&self, message: &str);
}

/// Recovery actions. Production delegates to the recorded-artifact recovery
/// (control ledger + manifest + Backup API destination restore).
trait RecoveryActions {
  fn recover(&self) -> Result<Option<PathBuf>, String>;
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

fn ask(
  app: &AppHandle,
  message: String,
  title: &str,
  buttons: MessageDialogButtons,
) -> MessageDialogResult {
  let (tx, rx) = mpsc::channel();
  let dialog_app = app.clone();
  let title = title.to_string();
  let _ = app.run_on_main_thread(move || {
    dialog_app
      .dialog()
      .message(message)
      .title(title)
      .kind(MessageDialogKind::Warning)
      .buttons(buttons)
      .show_with_result(move |result| {
        let _ = tx.send(result);
      });
  });
  rx.recv_timeout(DIALOG_TIMEOUT)
    .unwrap_or(MessageDialogResult::Cancel)
}

fn ask_choice(app: &AppHandle, message: &str) -> RecoveryChoice {
  let result = ask(
    app,
    message.to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::YesNoCancelCustom(
      RETRY_LABEL.to_string(),
      RESTORE_PREVIOUS_LABEL.to_string(),
      QUIT_LABEL.to_string(),
    ),
  );
  choice_from_result(result)
}

fn choice_from_result(result: MessageDialogResult) -> RecoveryChoice {
  match result {
    MessageDialogResult::Yes => RecoveryChoice::Retry,
    MessageDialogResult::No => RecoveryChoice::RestorePrevious,
    MessageDialogResult::Custom(label) if label == RETRY_LABEL => RecoveryChoice::Retry,
    MessageDialogResult::Custom(label) if label == RESTORE_PREVIOUS_LABEL => {
      RecoveryChoice::RestorePrevious
    }
    _ => RecoveryChoice::Quit,
  }
}

fn confirm_restore_previous(app: &AppHandle) -> bool {
  let result = ask(
    app,
    "Restore the previous database?\n\n\
     The recorded preserved copy is validated before it replaces the live files. \
     The current files are quarantined first - nothing is deleted."
      .to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::OkCancelCustom(
      RESTORE_PREVIOUS_LABEL.to_string(),
      CANCEL_LABEL.to_string(),
    ),
  );
  confirm_from_result(result)
}

fn confirm_from_result(result: MessageDialogResult) -> bool {
  match result {
    MessageDialogResult::Ok => true,
    MessageDialogResult::Custom(label) => label == RESTORE_PREVIOUS_LABEL,
    _ => false,
  }
}

fn show_notice(app: &AppHandle, message: &str) {
  let _ = ask(
    app,
    message.to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::Ok,
  );
}

fn describe(
  data_dir: &Path,
  leftover: Option<&RestoreLeftover>,
  reason: Option<&str>,
) -> String {
  let recorded = recorded_recovery(data_dir).ok().flatten();
  let operation = match &recorded {
    Some(plan) => format!(
      "\nOperation: {}\nRecorded preserved database: {}",
      plan.operation_id, plan.preserved_filename
    ),
    None => "\nOperation: unknown (no recorded recovery plan)".to_string(),
  };
  let detail_block = match reason {
    Some(detail) => format!("\nReason: {detail}"),
    None => String::new(),
  };
  let mut files = Vec::new();
  if let Some(leftover) = leftover {
    files.extend(leftover.pre_restore().iter().map(|path| file_name(path)));
    if let Some(partial) = leftover.partial() {
      files.push(file_name(partial));
    }
    if let Some(staged) = leftover.staged() {
      files.push(file_name(staged));
    }
  }
  let files_block = if files.is_empty() {
    String::new()
  } else {
    format!("\n\nFiles found:\n  {}", files.join("\n  "))
  };
  format!(
    "A database restore did not finish safely.{operation}{detail_block}{files_block}\n\n\
     Recovery restores the exact recorded database after quarantining the current files. \
     No file is deleted."
  )
}

fn file_name(path: &Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default()
}

struct NativePrompts<'a> {
  app: &'a AppHandle,
}

impl RecoveryPrompts for NativePrompts<'_> {
  fn choice(&self, message: &str) -> RecoveryChoice {
    ask_choice(self.app, message)
  }

  fn confirm_restore_previous(&self) -> bool {
    confirm_restore_previous(self.app)
  }

  fn notice(&self, message: &str) {
    show_notice(self.app, message)
  }
}

struct ShellActions<'a> {
  data_dir: &'a Path,
  logger: &'a dyn Logger,
}

impl RecoveryActions for ShellActions<'_> {
  fn recover(&self) -> Result<Option<PathBuf>, String> {
    recover_recorded_database(self.data_dir, self.logger)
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
    match prompts.choice(&describe(data_dir, leftover.as_ref(), recovery_reason)) {
      RecoveryChoice::Quit => return false,
      RecoveryChoice::Retry => match actions.recover() {
        Ok(Some(restored)) => {
          prompts.notice(&format!(
            "Recovered {}. RTWiki will start with it.",
            file_name(&restored)
          ));
          return true;
        }
        Ok(None) => prompts.notice(
          "There is no recorded restore to recover. Keep the preserved files and recover them manually.",
        ),
        Err(error) => prompts.notice(&format!("The recorded database was not recovered: {error}")),
      },
      RecoveryChoice::RestorePrevious => {
        if !prompts.confirm_restore_previous() {
          continue;
        }
        match actions.recover() {
          Ok(Some(restored)) => {
            prompts.notice(&format!(
              "Restored {}. RTWiki will start with it.",
              file_name(&restored)
            ));
            return true;
          }
          Ok(None) => prompts.notice(
            "There is no recorded restore to recover. Keep the preserved files and recover them manually.",
          ),
          Err(error) => prompts.notice(&format!("The recorded database was not recovered: {error}")),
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
