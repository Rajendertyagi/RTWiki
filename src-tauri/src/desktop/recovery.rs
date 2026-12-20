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
//!
//! The control loop is generic over a [`RecoveryPrompts`] and a
//! [`RecoveryActions`] seam: the native dialogs and the real backup service
//! are the production implementations, while unit tests script both without a
//! window or a database.

use super::state::ShellState;
use crate::core::logging::{LogContext, Logger};
use crate::features::backup::{
  assess_restore_leftovers, read_restore_journal, restore_previous_database,
  retry_restore_recovery, RecoveryRetryOutcome, RestoreJournalRead, RestoreLeftover,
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

/// How long a dialog may stay unanswered before startup gives up and quits.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(300);

const RECOVERY_TITLE: &str = "RTWiki - restore recovery";
const RETRY_LABEL: &str = "Retry recovery";
const RESTORE_PREVIOUS_LABEL: &str = "Restore previous database";
const QUIT_LABEL: &str = "Quit";
const CANCEL_LABEL: &str = "Cancel";

/// The questions the recovery loop asks. The native dialogs are the
/// production implementation; tests answer without a window.
trait RecoveryPrompts {
  fn choice(&self, message: &str) -> RecoveryChoice;
  fn confirm_restore_previous(&self) -> bool;
  fn notice(&self, message: &str);
}

/// The recovery actions the loop can run. Production delegates to the backup
/// service; tests script the outcomes.
trait RecoveryActions {
  fn retry(&self) -> RecoveryRetryOutcome;
  fn restore_previous(&self) -> Result<PathBuf, String>;
}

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

/// The mapping from a dialog answer to the recovery choice. Windows returns
/// the pressed custom button's label in `Custom`; Yes/No are the first two
/// buttons elsewhere. Anything else - Cancel, a close, the timeout - quits.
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

/// The second step: the restore-previous choice is confirmed before it
/// replaces the live database.
fn confirm_restore_previous(app: &AppHandle) -> bool {
  let result = ask(
    app,
    "Restore the previous database?\n\n\
     The current database files are moved aside first - nothing is deleted. \
     The preserved copy is validated before it replaces them."
      .to_string(),
    RECOVERY_TITLE,
    MessageDialogButtons::OkCancelCustom(
      RESTORE_PREVIOUS_LABEL.to_string(),
      CANCEL_LABEL.to_string(),
    ),
  );
  confirm_from_result(result)
}

/// Only an explicit Ok (or the custom restore button Windows reports) confirms.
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

/// Production prompts: the native dialogs.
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

/// Production actions: the backup recovery service.
struct ShellActions<'a> {
  data_dir: &'a Path,
  logger: &'a dyn Logger,
}

impl RecoveryActions for ShellActions<'_> {
  fn retry(&self) -> RecoveryRetryOutcome {
    retry_restore_recovery(self.data_dir, self.logger)
  }

  fn restore_previous(&self) -> Result<PathBuf, String> {
    restore_previous_database(self.data_dir, chrono::Utc::now(), self.logger)
  }
}

/// The control loop, separated from the native dialogs and the real service
/// so every branch can be driven headlessly. Returns false when the process
/// should quit instead of starting.
fn resolve_restore_recovery_with(
  data_dir: &Path,
  prompts: &dyn RecoveryPrompts,
  actions: &dyn RecoveryActions,
) -> bool {
  loop {
    let Some(leftover) = assess_restore_leftovers(data_dir) else {
      return true;
    };
    if !leftover.refuses_startup() {
      // A completed restore's kept files: the backend reports them.
      return true;
    }
    match prompts.choice(&describe(data_dir, &leftover)) {
      RecoveryChoice::Quit => return false,
      RecoveryChoice::Retry => match actions.retry() {
        RecoveryRetryOutcome::Recovered => return true,
        RecoveryRetryOutcome::NoLiveDatabase => prompts.notice(
          "There is no live database to verify. Restore the previous database, or quit and recover the files yourself.",
        ),
        RecoveryRetryOutcome::LiveDatabaseInvalid(detail) => prompts.notice(
          &format!(
            "The live database did not pass validation ({detail}). It was not changed and every recovery file is preserved."
          ),
        ),
      },
      RecoveryChoice::RestorePrevious => {
        if !prompts.confirm_restore_previous() {
          continue;
        }
        match actions.restore_previous() {
          Ok(restored) => {
            prompts.notice(&format!(
              "Restored {}. RTWiki will start with it.",
              file_name(&restored)
            ));
            return true;
          }
          Err(error) => prompts.notice(&format!("The previous database was not restored: {error}")),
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
  resolve_restore_recovery_with(&data_dir, &prompts, &actions)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::features::backup::{
    write_restore_journal, JournalWorkerState, RestoreJournal, RestoreStage,
    RESTORE_JOURNAL_SCHEMA_VERSION,
  };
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

  fn journal(stage: RestoreStage) -> RestoreJournal {
    RestoreJournal {
      schema_version: RESTORE_JOURNAL_SCHEMA_VERSION,
      operation_id: "operation-123".to_string(),
      stage,
      candidate_filename: Some("rtwiki-backup-daily".to_string()),
      pre_restore_filename: None,
      worker_state: JournalWorkerState::Closed,
      updated_at: "2026-01-01T00:00:00.000Z".to_string(),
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

  #[test]
  fn describe_lists_file_names_and_never_absolute_paths() {
    let dir = interrupted_dir();
    let data_dir = dir.path();
    let pre = data_dir.join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    let partial = data_dir.join("rtwiki.restore-partial");
    let staged = data_dir.join("rtwiki.restore-candidate");
    std::fs::write(&partial, b"partial").expect("partial");
    std::fs::write(&staged, b"staged").expect("staged");
    write_restore_journal(data_dir, &journal(RestoreStage::NeedsRecovery)).expect("journal");

    let leftover = assess_restore_leftovers(data_dir).expect("leftover");
    let message = describe(data_dir, &leftover);

    assert!(message.contains("operation-123"), "{message}");
    assert!(message.contains("needs_recovery"), "{message}");
    for path in [&pre, &partial, &staged] {
      let name = path.file_name().expect("name").to_string_lossy();
      assert!(message.contains(name.as_ref()), "missing {name}: {message}");
    }
    let absolute = data_dir.to_string_lossy();
    assert!(
      !message.contains(absolute.as_ref()),
      "the absolute data dir leaked: {message}"
    );
    // Every file line is a bare name, never a path.
    let files = message.split("Files found:").nth(1).expect("files section");
    for line in files.lines().map(str::trim) {
      if line.starts_with("rtwiki.") {
        assert!(
          !line.contains(std::path::MAIN_SEPARATOR),
          "a path leaked into the file list: {line}"
        );
      }
    }
  }

  #[test]
  fn dialog_results_map_to_the_expected_choice() {
    use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

    assert_eq!(choice_from_result(Yes), RecoveryChoice::Retry);
    assert_eq!(choice_from_result(No), RecoveryChoice::RestorePrevious);
    assert_eq!(
      choice_from_result(Custom(RETRY_LABEL.to_string())),
      RecoveryChoice::Retry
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
  fn confirmation_maps_only_explicit_ok_or_the_restore_button() {
    use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

    assert!(confirm_from_result(Ok));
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

    fn confirm_restore_previous(&self) -> bool {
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
    retries: RefCell<VecDeque<RecoveryRetryOutcome>>,
    restores: RefCell<VecDeque<Result<PathBuf, String>>>,
    retry_calls: Cell<usize>,
    restore_calls: Cell<usize>,
  }

  impl RecoveryActions for ScriptedActions {
    fn retry(&self) -> RecoveryRetryOutcome {
      self.retry_calls.set(self.retry_calls.get() + 1);
      self
        .retries
        .borrow_mut()
        .pop_front()
        .expect("a scripted retry outcome")
    }

    fn restore_previous(&self) -> Result<PathBuf, String> {
      self.restore_calls.set(self.restore_calls.get() + 1);
      self
        .restores
        .borrow_mut()
        .pop_front()
        .expect("a scripted restore outcome")
    }
  }

  #[test]
  fn a_quit_choice_stops_startup() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Quit], &[]);
    let actions = ScriptedActions::default();

    assert!(!resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    let asked = prompts.asked.borrow();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("rtwiki.pre-restore-"), "{}", asked[0]);
    assert_eq!(actions.retry_calls.get(), 0);
    assert_eq!(actions.restore_calls.get(), 0);
  }

  #[test]
  fn a_recovered_retry_starts() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Retry], &[]);
    let actions = ScriptedActions::default();
    actions
      .retries
      .borrow_mut()
      .push_back(RecoveryRetryOutcome::Recovered);

    assert!(resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.retry_calls.get(), 1);
    assert!(prompts.notices.borrow().is_empty());
  }

  #[test]
  fn a_failed_retry_notices_then_a_confirmed_restore_starts() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(
      &[RecoveryChoice::Retry, RecoveryChoice::RestorePrevious],
      &[true],
    );
    let actions = ScriptedActions::default();
    actions
      .retries
      .borrow_mut()
      .push_back(RecoveryRetryOutcome::NoLiveDatabase);
    actions.restores.borrow_mut().push_back(Ok(PathBuf::from(
      "D:/somewhere/data/rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
    )));

    assert!(resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.retry_calls.get(), 1);
    assert_eq!(actions.restore_calls.get(), 1);
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(notices[0].contains("no live database"), "{}", notices[0]);
    assert!(
      notices[1].contains("Restored rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      "{}",
      notices[1]
    );
    assert!(
      !notices[1].contains("somewhere"),
      "the notice names the file, never its directory: {}",
      notices[1]
    );
  }

  #[test]
  fn a_declined_confirmation_asks_again_without_restoring() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(
      &[
        RecoveryChoice::RestorePrevious,
        RecoveryChoice::RestorePrevious,
        RecoveryChoice::Quit,
      ],
      &[false, false],
    );
    let actions = ScriptedActions::default();

    assert!(!resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.restore_calls.get(), 0);
    assert_eq!(prompts.asked.borrow().len(), 3);
  }

  #[test]
  fn an_invalid_live_database_notices_and_keeps_asking() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Retry, RecoveryChoice::Quit], &[]);
    let actions = ScriptedActions::default();
    actions
      .retries
      .borrow_mut()
      .push_back(RecoveryRetryOutcome::LiveDatabaseInvalid(
        "corrupt".to_string(),
      ));

    assert!(!resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("corrupt"), "{}", notices[0]);
  }

  #[test]
  fn a_settled_leftover_starts_without_asking() {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("rtwiki.sqlite"), b"live").expect("live database");
    std::fs::write(
      dir
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved copy");
    let prompts = ScriptedPrompts::new(&[], &[]);
    let actions = ScriptedActions::default();

    assert!(resolve_restore_recovery_with(
      dir.path(),
      &prompts,
      &actions
    ));
    assert!(prompts.asked.borrow().is_empty());
    assert_eq!(actions.retry_calls.get(), 0);
  }
}
