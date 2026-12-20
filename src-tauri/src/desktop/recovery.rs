//! Startup recovery for an interrupted or ambiguous restore (P2.1).
//!
//! The backend refuses to start when the restore journal and the files do not
//! show a settled state. The shell then asks the user with a native two-step
//! dialog and runs the chosen recovery through the backup service.
//!
//! The dialogs are non-blocking (`show_with_result`): the answer comes back
//! through a channel that this startup thread waits on, so the UI thread is
//! never parked. (`desktop::lifecycle::fatal` uses `blocking_show` on the main
//! thread for an unrecoverable error; that pattern is deliberately not copied
//! here.)

use super::state::ShellState;
use crate::core::logging::{LogContext, Logger};
use crate::features::backup::{
  assess_restore_leftovers, read_restore_journal, restore_previous_database,
  retry_restore_recovery, RecoveryRetryOutcome, RestoreJournalRead, RestoreLeftover,
};
use std::path::Path;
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

/// How long a dialog may stay unanswered before startup gives up and quits.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

/// The shell's `log` facade behind the backend's `Logger` trait, so the
/// recovery service's messages land in the shell log file.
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

/// Shows one dialog from the main thread and waits for its answer here.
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
  // A dialog nobody answers must not hang startup forever.
  rx.recv_timeout(DIALOG_TIMEOUT)
    .unwrap_or(MessageDialogResult::Cancel)
}

fn ask_choice(app: &AppHandle, message: &str) -> RecoveryChoice {
  const RETRY: &str = "Retry recovery";
  const RESTORE: &str = "Restore previous database";
  let result = ask(
    app,
    message.to_string(),
    "RTWiki - restore recovery",
    MessageDialogButtons::YesNoCancelCustom(
      RETRY.to_string(),
      RESTORE.to_string(),
      "Quit".to_string(),
    ),
  );
  match result {
    MessageDialogResult::Yes => RecoveryChoice::Retry,
    MessageDialogResult::No => RecoveryChoice::RestorePrevious,
    // Windows returns the pressed custom button's label.
    MessageDialogResult::Custom(label) if label == RETRY => RecoveryChoice::Retry,
    MessageDialogResult::Custom(label) if label == RESTORE => RecoveryChoice::RestorePrevious,
    _ => RecoveryChoice::Quit,
  }
}

/// The second step: the restore-previous choice is confirmed before it
/// replaces the live database.
fn confirm_restore_previous(app: &AppHandle) -> bool {
  const RESTORE: &str = "Restore previous database";
  let result = ask(
    app,
    "Restore the previous database?\n\n\
     The current database files are moved aside first - nothing is deleted. \
     The preserved copy is validated before it replaces them."
      .to_string(),
    "RTWiki - restore recovery",
    MessageDialogButtons::OkCancelCustom(RESTORE.to_string(), "Cancel".to_string()),
  );
  match result {
    MessageDialogResult::Ok => true,
    MessageDialogResult::Custom(label) => label == RESTORE,
    _ => false,
  }
}

fn show_notice(app: &AppHandle, message: &str) {
  let _ = ask(
    app,
    message.to_string(),
    "RTWiki - restore recovery",
    MessageDialogButtons::Ok,
  );
}

/// The dialog text: operation, stage and the files found (file names only -
/// never the user's absolute paths).
fn describe(data_dir: &Path, leftover: &RestoreLeftover) -> String {
  let journal = match read_restore_journal(data_dir) {
    RestoreJournalRead::Valid(journal) => Some(journal),
    _ => None,
  };
  let operation = match &journal {
    Some(journal) => format!(
      "\nOperation: {}\nStage: {}",
      journal.operation_id, journal.stage
    ),
    None => "\nOperation: unknown".to_string(),
  };
  let mut files: Vec<String> = leftover
    .pre_restore()
    .iter()
    .map(|path| file_name(path))
    .collect();
  if let Some(partial) = leftover.partial() {
    files.push(file_name(partial));
  }
  if let Some(staged) = leftover.staged() {
    files.push(file_name(staged));
  }
  format!(
    "A database restore did not finish safely.{operation}\n\nFiles found:\n  {}\n\n\
     Retry recovery keeps the current database only if it validates. \
     Restore previous database puts the preserved copy back. \
     No file is deleted either way.",
    files.join("\n  ")
  )
}

fn file_name(path: &Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default()
}

/// Runs the startup recovery dialog when a restore left a state startup
/// refuses. Returns false when the process should quit instead of starting.
pub(crate) fn resolve_restore_recovery(app: &AppHandle) -> bool {
  let Some(state) = app.try_state::<ShellState>() else {
    return true;
  };
  let data_dir = state.paths.data_dir.clone();
  let logger = ShellRecoveryLogger;
  loop {
    let Some(leftover) = assess_restore_leftovers(&data_dir) else {
      return true;
    };
    if !leftover.refuses_startup() {
      // A completed restore's kept files: the backend reports them.
      return true;
    }
    match ask_choice(app, &describe(&data_dir, &leftover)) {
      RecoveryChoice::Quit => return false,
      RecoveryChoice::Retry => match retry_restore_recovery(&data_dir, &logger) {
        RecoveryRetryOutcome::Recovered => return true,
        RecoveryRetryOutcome::NoLiveDatabase => show_notice(
          app,
          "There is no live database to verify. Restore the previous database, or quit and recover the files yourself.",
        ),
        RecoveryRetryOutcome::LiveDatabaseInvalid(detail) => show_notice(
          app,
          &format!(
            "The live database did not pass validation ({detail}). It was not changed and every recovery file is preserved."
          ),
        ),
      },
      RecoveryChoice::RestorePrevious => {
        if !confirm_restore_previous(app) {
          continue;
        }
        match restore_previous_database(&data_dir, chrono::Utc::now(), &logger) {
          Ok(restored) => {
            show_notice(
              app,
              &format!(
                "Restored {}. RTWiki will start with it.",
                file_name(&restored)
              ),
            );
            return true;
          }
          Err(error) => show_notice(
            app,
            &format!("The previous database was not restored: {error}"),
          ),
        }
      }
    }
  }
}
