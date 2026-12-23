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

/// The ways out of an interrupted restore. The two recovery entries run the
/// same recorded recovery; they stay distinct because that is the dialog the
/// user knows, and each is labelled for what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryChoice {
  Recover,
  RestorePrevious,
  Quit,
}

const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

const RECOVERY_TITLE: &str = "RTWiki - restore recovery";
/// The recovery button, shared by the choice dialog and its confirmation:
/// both entries execute the recorded recovery, never a different file.
const RECOVER_LABEL: &str = "Recover recorded database";
const RESTORE_PREVIOUS_LABEL: &str = "Restore previous database";
const QUIT_LABEL: &str = "Quit";
const CANCEL_LABEL: &str = "Cancel";

trait RecoveryPrompts {
  fn choice(&self, message: &str) -> RecoveryChoice;
  /// The one confirmation required before either recovery choice runs.
  fn confirm_recovery(&self) -> bool;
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
      RECOVER_LABEL.to_string(),
      RESTORE_PREVIOUS_LABEL.to_string(),
      QUIT_LABEL.to_string(),
    ),
  );
  choice_from_result(result)
}

fn choice_from_result(result: MessageDialogResult) -> RecoveryChoice {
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
fn confirm_recovery(app: &AppHandle) -> bool {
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

fn confirm_from_result(result: MessageDialogResult) -> bool {
  match result {
    MessageDialogResult::Ok => true,
    // Only an explicit recovery answer confirms; Cancel, a close and the
    // timeout all decline.
    MessageDialogResult::Custom(label) => label == RECOVER_LABEL || label == RESTORE_PREVIOUS_LABEL,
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

fn describe(data_dir: &Path, leftover: Option<&RestoreLeftover>, reason: Option<&str>) -> String {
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

  fn confirm_recovery(&self) -> bool {
    confirm_recovery(self.app)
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
      // Both recovery entries run the same recorded recovery, so one rule
      // covers both: explicit confirmation first, then the single action.
      RecoveryChoice::Recover | RecoveryChoice::RestorePrevious => {
        if !prompts.confirm_recovery() {
          continue;
        }
        match actions.recover() {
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::config::DATABASE_FILENAME;
  use crate::features::backup::restore_service::ControlLedger;
  use std::cell::{Cell, RefCell};
  use std::collections::VecDeque;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new() -> Self {
      let path = std::env::temp_dir().join(format!(
        "rtwiki-shell-recovery-test-{}",
        uuid::Uuid::new_v4()
      ));
      std::fs::create_dir_all(&path).expect("temp dir");
      Self(path)
    }

    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  /// A data directory startup refuses: no live database, but a preserved copy.
  fn interrupted_dir() -> TempDir {
    let dir = TempDir::new();
    std::fs::write(
      dir
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved copy");
    dir
  }

  /// A leftover startup accepts: the live database is readable (baseline
  /// generation) and the control ledger is a terminal empty history, so
  /// reconciliation proceeds while the kept pre-restore copy is still there.
  /// Only minimal SQLite state is used -- never the application's database.
  fn settled_leftover_dir() -> TempDir {
    let dir = TempDir::new();
    {
      let conn = rusqlite::Connection::open(dir.path().join(DATABASE_FILENAME)).expect("live db");
      conn
        .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .expect("settings table");
    }
    ControlLedger::init_new(dir.path()).expect("empty terminal ledger");
    std::fs::write(
      dir
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved copy");
    dir
  }

  #[test]
  fn dialog_results_map_to_the_expected_choice() {
    use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

    assert_eq!(choice_from_result(Yes), RecoveryChoice::Recover);
    assert_eq!(choice_from_result(No), RecoveryChoice::RestorePrevious);
    assert_eq!(
      choice_from_result(Custom(RECOVER_LABEL.to_string())),
      RecoveryChoice::Recover
    );
    assert_eq!(
      choice_from_result(Custom(RESTORE_PREVIOUS_LABEL.to_string())),
      RecoveryChoice::RestorePrevious
    );
    assert_eq!(
      choice_from_result(Custom(QUIT_LABEL.to_string())),
      RecoveryChoice::Quit
    );
    // A dialog nobody answered (timeout => Cancel) quits instead of recovering.
    assert_eq!(choice_from_result(Cancel), RecoveryChoice::Quit);
    assert_eq!(choice_from_result(Ok), RecoveryChoice::Quit);
    assert_eq!(
      choice_from_result(Custom("something else".to_string())),
      RecoveryChoice::Quit
    );
  }

  #[test]
  fn the_confirmation_maps_only_an_explicit_ok_or_recovery_answer() {
    use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

    assert!(confirm_from_result(Ok));
    assert!(confirm_from_result(Custom(RECOVER_LABEL.to_string())));
    assert!(confirm_from_result(Custom(
      RESTORE_PREVIOUS_LABEL.to_string()
    )));
    assert!(!confirm_from_result(Cancel));
    assert!(!confirm_from_result(Custom(CANCEL_LABEL.to_string())));
    assert!(!confirm_from_result(Yes));
    assert!(!confirm_from_result(No));
  }

  #[derive(Default)]
  struct ScriptedPrompts {
    choices: RefCell<VecDeque<RecoveryChoice>>,
    confirmations: RefCell<VecDeque<bool>>,
    asked: RefCell<Vec<String>>,
    notices: RefCell<Vec<String>>,
  }

  impl ScriptedPrompts {
    fn new(choices: &[RecoveryChoice], confirmations: &[bool]) -> Self {
      Self {
        choices: RefCell::new(choices.iter().copied().collect()),
        confirmations: RefCell::new(confirmations.iter().copied().collect()),
        asked: RefCell::new(Vec::new()),
        notices: RefCell::new(Vec::new()),
      }
    }
  }

  impl RecoveryPrompts for ScriptedPrompts {
    fn choice(&self, message: &str) -> RecoveryChoice {
      self.asked.borrow_mut().push(message.to_string());
      self
        .choices
        .borrow_mut()
        .pop_front()
        .expect("a scripted choice for every question")
    }

    fn confirm_recovery(&self) -> bool {
      self
        .confirmations
        .borrow_mut()
        .pop_front()
        .expect("a scripted confirmation for every question")
    }

    fn notice(&self, message: &str) {
      self.notices.borrow_mut().push(message.to_string());
    }
  }

  #[derive(Default)]
  struct ScriptedActions {
    outcomes: RefCell<VecDeque<Result<Option<PathBuf>, String>>>,
    calls: Cell<usize>,
  }

  impl ScriptedActions {
    fn new(outcomes: &[Result<Option<PathBuf>, String>]) -> Self {
      Self {
        outcomes: RefCell::new(outcomes.iter().cloned().collect()),
        calls: Cell::new(0),
      }
    }
  }

  impl RecoveryActions for ScriptedActions {
    fn recover(&self) -> Result<Option<PathBuf>, String> {
      self.calls.set(self.calls.get() + 1);
      self
        .outcomes
        .borrow_mut()
        .pop_front()
        .expect("a scripted recovery outcome")
    }
  }

  #[test]
  fn a_quit_choice_stops_startup() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Quit], &[]);
    let actions = ScriptedActions::default();

    assert!(!resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(prompts.asked.borrow().len(), 1);
    assert_eq!(actions.calls.get(), 0);
  }

  #[test]
  fn a_settled_leftover_starts_without_asking() {
    let dir = settled_leftover_dir();
    let prompts = ScriptedPrompts::default();
    let actions = ScriptedActions::default();

    assert!(resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert!(prompts.asked.borrow().is_empty());
    assert_eq!(actions.calls.get(), 0);
  }

  #[test]
  fn a_confirmed_recovery_starts_and_names_only_the_file() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::RestorePrevious], &[true]);
    let actions = ScriptedActions::new(&[Ok(Some(PathBuf::from(
      "D:/somewhere/data/rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
    )))]);

    assert!(resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.calls.get(), 1);
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
      notices[0].contains("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      "{}",
      notices[0]
    );
    assert!(
      !notices[0].contains("somewhere"),
      "the notice names the file, never its directory: {}",
      notices[0]
    );
  }

  #[test]
  fn a_declined_confirmation_asks_again_without_recovering() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(
      &[
        RecoveryChoice::Recover,
        RecoveryChoice::RestorePrevious,
        RecoveryChoice::Quit,
      ],
      &[false, false],
    );
    let actions = ScriptedActions::default();

    assert!(!resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(
      actions.calls.get(),
      0,
      "a declined confirmation never recovers"
    );
    // Both entries ask the same confirmation: each declined question returned
    // to the choice instead of running the recovery.
    assert_eq!(prompts.asked.borrow().len(), 3);
  }

  #[test]
  fn a_recovery_error_notices_and_keeps_the_loop() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
    let actions = ScriptedActions::new(&[Err("the ledger cannot be read".to_string())]);

    assert!(!resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.calls.get(), 1);
    assert_eq!(prompts.asked.borrow().len(), 2, "the loop asks again");
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
      notices[0].contains("the ledger cannot be read"),
      "{}",
      notices[0]
    );
  }

  #[test]
  fn an_unrecorded_recovery_notices_and_keeps_asking() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
    let actions = ScriptedActions::new(&[Ok(None)]);

    assert!(!resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.calls.get(), 1);
    assert_eq!(prompts.asked.borrow().len(), 2);
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("no recorded restore"), "{}", notices[0]);
  }
}
