use super::{RecoveryChoice, RecoveryPrompts};
use crate::features::backup::restore_service::{RecordedRecovery, RestoreLeftover};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_dialog::{
  DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

pub(super) const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) const RECOVERY_TITLE: &str = "RTWiki - restore recovery";
/// The recovery button, shared by the choice dialog and its confirmation:
/// both entries execute the recorded recovery, never a different file.
pub(super) const RECOVER_LABEL: &str = "Recover recorded database";
pub(super) const RESTORE_PREVIOUS_LABEL: &str = "Restore previous database";
pub(super) const QUIT_LABEL: &str = "Quit";
pub(super) const CANCEL_LABEL: &str = "Cancel";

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

pub(super) fn ask_choice(app: &AppHandle, message: &str) -> RecoveryChoice {
  let result = ask(
    app,
    message.to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::YesNoCancelCustom(
      RECOVER_LABEL.to_string(),
      RESTORE_PREVIOUS_LABEL.to_string(),
      QUIT_LABEL.to_string(),
    ),
  );
  choice_from_result(result)
}

pub(super) fn choice_from_result(result: MessageDialogResult) -> RecoveryChoice {
  match result {
    MessageDialogResult::Yes => RecoveryChoice::Recover,
    MessageDialogResult::No => RecoveryChoice::RestorePrevious,
    MessageDialogResult::Custom(label) if label == RECOVER_LABEL => RecoveryChoice::Recover,
    MessageDialogResult::Custom(label) if label == RESTORE_PREVIOUS_LABEL => {
      RecoveryChoice::RestorePrevious
    }
    _ => RecoveryChoice::Quit,
  }
}

/// The single confirmation both recovery choices share: either one runs the
/// same recorded recovery, so neither may replace the live files unasked.
pub(super) fn confirm_recovery(app: &AppHandle) -> bool {
  let result = ask(
    app,
    "Recover the recorded database?\n\n\
     The exact recorded preserved copy is validated before it replaces the live files. \
     The current files are quarantined first - nothing is deleted."
      .to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::OkCancelCustom(RECOVER_LABEL.to_string(), CANCEL_LABEL.to_string()),
  );
  confirm_from_result(result)
}

pub(super) fn confirm_from_result(result: MessageDialogResult) -> bool {
  match result {
    MessageDialogResult::Ok => true,
    // Only an explicit recovery answer confirms; Cancel, a close and the
    // timeout all decline.
    MessageDialogResult::Custom(label) => label == RECOVER_LABEL || label == RESTORE_PREVIOUS_LABEL,
    _ => false,
  }
}

pub(super) fn show_notice(app: &AppHandle, message: &str) {
  let _ = ask(
    app,
    message.to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::Ok,
  );
}

pub(super) fn describe(
  leftover: Option<&RestoreLeftover>,
  reason: Option<&str>,
  recorded: &Result<Option<RecordedRecovery>, String>,
) -> String {
  let operation = match recorded {
    Ok(Some(plan)) => format!(
      "\nOperation: {}\nRecorded preserved database: {}",
      plan.operation_id, plan.preserved_filename
    ),
    Ok(None) => "\nOperation: unknown (no recorded recovery plan)".to_string(),
    Err(detail) => format!("\nOperation: cannot be selected ({detail})"),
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

pub(super) fn file_name(path: &Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default()
}

pub(super) struct NativePrompts<'a> {
  pub(super) app: &'a AppHandle,
}

impl RecoveryPrompts for NativePrompts<'_> {
  fn choice(&self, message: &str) -> RecoveryChoice {
    ask_choice(self.app, message)
  }

  fn confirm_recovery(&self) -> bool {
    confirm_recovery(self.app)
  }

  fn notice(&self, message: &str) {
    show_notice(self.app, message)
  }
}
