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
  assess_restore_leftovers, reconcile_startup, recorded_recovery, recorded_recovery_for,
  recover_recorded_database, RecordedRecovery, RestoreLeftover, StartupDecision,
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
/// (control ledger + manifest + Backup API destination restore) for exactly the
/// operation the dialog showed. `None` means no recorded operation exists: the
/// action reports that and never authorizes a selection.
trait RecoveryActions {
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

fn describe(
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::config::DATABASE_FILENAME;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::restore_service::{
    file_size_and_sha256, live_generation, ControlLedger, ExecutionPhase, GenerationState,
    LedgerStage, ManifestEntry, RestoreOperationRecord,
  };
  use std::cell::{Cell, RefCell};
  use std::collections::VecDeque;
  use std::time::Duration;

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

  // --- Recovery selection end to end -------------------------------------

  const OLDER_ID: &str = "op-older";
  const NEWER_ID: &str = "op-newer";
  const OLDER_ORIGINAL: &str = "generation-older-original";
  const NEWER_RESTORED: &str = "generation-newer-restored";
  const OLDER_PRESERVED: &str = "rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite";
  const NEWER_PRESERVED: &str = "rtwiki.pre-restore-2026-06-01T00-00-00-000Zrtwiki.sqlite";
  const QUARANTINE: &str = "rtwiki.restore-quarantine-e2e";

  async fn open_seeded(dir: &Path, title: &str) -> DbWorker {
    let worker = DbWorker::start_blocking(
      dir.join(DATABASE_FILENAME),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("worker starts");
    let title = title.to_string();
    worker
      .submit(move |conn| {
        conn.execute(
          "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
           VALUES (?1, ?2, 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
          rusqlite::params![title, title],
        )?;
        Ok(())
      })
      .await
      .expect("seed page");
    worker
  }

  /// Builds a migrated database at the live path, writes `generation`, closes
  /// it and renames it to `name`, returning the preserved path.
  async fn preserved_database(dir: &Path, name: &str, title: &str, generation: &str) -> PathBuf {
    let worker = open_seeded(dir, title).await;
    let generation = generation.to_string();
    worker
      .submit(move |conn| {
        crate::features::settings::repo::write_generation_core(conn, &generation)
          .map_err(|err| crate::core::error::CoreError::Config(err.to_string()))?;
        Ok(())
      })
      .await
      .expect("generation");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let target = dir.join(name);
    std::fs::rename(dir.join(DATABASE_FILENAME), &target).expect("preserve");
    target
  }

  async fn live_title(dir: &Path) -> String {
    let worker = DbWorker::start_blocking(
      dir.join(DATABASE_FILENAME),
      dir.join("attachments"),
      create_console_logger(),
    )
    .expect("live opens");
    let title: String = worker
      .submit(|conn| Ok(conn.query_row("SELECT title FROM pages", [], |row| row.get(0))?))
      .await
      .expect("read");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    title
  }

  fn live_manifest(dir: &Path) -> Vec<ManifestEntry> {
    let mut manifest = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
      let name = format!("{DATABASE_FILENAME}{suffix}");
      let path = dir.join(&name);
      if path.is_file() {
        let (size, sha256) = file_size_and_sha256(&path).expect("live identity");
        manifest.push(ManifestEntry { name, size, sha256 });
      }
    }
    manifest
  }

  fn record_preserved(record: &mut RestoreOperationRecord, preserved: &Path) {
    let (size, sha256) = file_size_and_sha256(preserved).expect("preserved identity");
    record.preserved_filename = preserved
      .file_name()
      .map(|name| name.to_string_lossy().into_owned());
    record.preserved_sha256 = Some(sha256);
    record.preserved_size = Some(size);
  }

  struct RecoveryFixture {
    dir: TempDir,
    older_preserved: PathBuf,
    newer_preserved: PathBuf,
  }

  /// A ledger with two valid unresolved records: the OLDER one (recorded
  /// first, so it is not the newest) has an unfinished quarantine, while the
  /// newer one has its own preserved identity but no recovery evidence.
  /// `newer_original` sets the newer record's original generation, which
  /// decides whether reconciliation settles after the older recovery.
  async fn recovery_fixture(newer_original: &str) -> RecoveryFixture {
    let dir = TempDir::new();
    let older_preserved =
      preserved_database(dir.path(), OLDER_PRESERVED, "Older", OLDER_ORIGINAL).await;
    let newer_preserved =
      preserved_database(dir.path(), NEWER_PRESERVED, "Newer", NEWER_RESTORED).await;
    // A live database whose exact files the older operation's quarantine pins.
    let live = open_seeded(dir.path(), "Live").await;
    assert!(live.close(Duration::from_secs(10)).await.closed);
    let manifest = live_manifest(dir.path());

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    let mut older = RestoreOperationRecord::accepted(
      OLDER_ID.to_string(),
      OLDER_ORIGINAL.to_string(),
      "generation-older-restored".to_string(),
      None,
      "2026-01-01T00:00:00.000Z",
    );
    older.stage = LedgerStage::NeedsRecovery;
    older.phase = ExecutionPhase::Preserving;
    record_preserved(&mut older, &older_preserved);
    ledger.record_accepted(&older).expect("older record");
    ledger
      .record_quarantine(OLDER_ID, QUARANTINE, &manifest, "t")
      .expect("older quarantine");

    let mut newer = RestoreOperationRecord::accepted(
      NEWER_ID.to_string(),
      newer_original.to_string(),
      NEWER_RESTORED.to_string(),
      None,
      "2026-01-02T00:00:00.000Z",
    );
    newer.stage = LedgerStage::Restoring;
    newer.phase = ExecutionPhase::Restoring;
    record_preserved(&mut newer, &newer_preserved);
    ledger.record_accepted(&newer).expect("newer record");

    RecoveryFixture {
      dir,
      older_preserved,
      newer_preserved,
    }
  }

  /// Runs the real recorded recovery for exactly the id it is given and keeps
  /// every id, so the test can prove what the dialog passed to execution.
  struct RecordingActions<'a> {
    data_dir: &'a Path,
    logger: &'a dyn crate::core::logging::Logger,
    ids: RefCell<Vec<String>>,
  }

  impl RecoveryActions for RecordingActions<'_> {
    fn recover(&self, operation_id: Option<&str>) -> Result<Option<PathBuf>, String> {
      let operation_id = operation_id.expect("the selected operation is carried to execution");
      self.ids.borrow_mut().push(operation_id.to_string());
      recover_recorded_database(self.data_dir, operation_id, self.logger).map(Some)
    }
  }

  /// The regression the re-audit found: startup selected the OLDER quarantined
  /// operation while the dialog and execution independently selected the
  /// newest unresolved one. One selection now drives all three, and recovery
  /// restores the older operation's preserved snapshot.
  #[tokio::test]
  async fn an_older_quarantined_operation_is_selected_described_and_recovered() {
    let fixture = recovery_fixture(OLDER_ORIGINAL).await;
    let dir = fixture.dir.path();

    let startup = reconcile_startup(dir);
    assert!(
      matches!(
        &startup,
        StartupDecision::RecoveryRequired {
          operation_id: Some(id),
          ..
        } if id == OLDER_ID
      ),
      "{startup:?}"
    );
    // The dialog's own selection (used when startup names no id) is the same.
    let selected = recorded_recovery(dir)
      .expect("the selection reads")
      .expect("one operation carries recovery evidence");
    assert_eq!(selected.operation_id, OLDER_ID);

    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover], &[true]);
    let logger = create_console_logger();
    let actions = RecordingActions {
      data_dir: dir,
      logger: logger.as_ref(),
      ids: RefCell::new(Vec::new()),
    };
    assert!(resolve_restore_recovery_loop(dir, &prompts, &actions));

    {
      let older_name = file_name(&fixture.older_preserved);
      let asked = prompts.asked.borrow();
      assert_eq!(asked.len(), 1, "{asked:?}");
      assert!(asked[0].contains(OLDER_ID), "{}", asked[0]);
      assert!(asked[0].contains(older_name.as_str()), "{}", asked[0]);
      assert!(
        !asked[0].contains(NEWER_ID),
        "the dialog describes only the operation startup refused on: {}",
        asked[0]
      );
    }
    assert_eq!(
      *actions.ids.borrow(),
      vec![OLDER_ID.to_string()],
      "execution receives exactly the described operation"
    );

    // Recovery acted on the older operation's preserved snapshot, never the
    // newest unresolved one's.
    assert_eq!(live_title(dir).await, "Older");
    assert_eq!(
      live_generation(&dir.join(DATABASE_FILENAME)),
      GenerationState::Value(OLDER_ORIGINAL.to_string())
    );
    assert!(fixture.newer_preserved.is_file());
    assert_eq!(
      live_generation(&fixture.newer_preserved),
      GenerationState::Value(NEWER_RESTORED.to_string())
    );
    // The success message waited for this: the newer operation is the newest
    // unresolved record and now reconciles against the restored generation.
    assert_eq!(
      reconcile_startup(dir),
      StartupDecision::RecordUnsuccessful {
        operation_id: NEWER_ID.to_string()
      }
    );
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
      notices[0].contains("RTWiki will start with it"),
      "{}",
      notices[0]
    );
  }

  /// A recovery can leave startup still refusing (here the newer unresolved
  /// operation no longer matches any recorded generation). The stale decision
  /// must never be reported as success: the loop notices and asks again.
  #[tokio::test]
  async fn a_recovery_that_leaves_startup_refusing_is_not_announced_as_success() {
    let fixture = recovery_fixture("generation-unrelated").await;
    let dir = fixture.dir.path();
    let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
    let logger = create_console_logger();
    let actions = RecordingActions {
      data_dir: dir,
      logger: logger.as_ref(),
      ids: RefCell::new(Vec::new()),
    };

    assert!(!resolve_restore_recovery_loop(dir, &prompts, &actions));
    assert_eq!(actions.ids.borrow().len(), 1);
    assert_eq!(prompts.asked.borrow().len(), 2, "the state is asked again");
    let notices = prompts.notices.borrow();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("still not settled"), "{}", notices[0]);
    assert!(
      !notices[0].contains("will start with it"),
      "a stale decision is never announced as success: {}",
      notices[0]
    );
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
    fn recover(&self, _operation_id: Option<&str>) -> Result<Option<PathBuf>, String> {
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

  /// A scripted recovery that leaves startup refusing is reported and asked
  /// again, never announced as success. The notice names only the recovered
  /// file, never its directory.
  #[test]
  fn a_confirmed_recovery_that_does_not_settle_is_not_announced_as_success() {
    let dir = interrupted_dir();
    let prompts = ScriptedPrompts::new(
      &[RecoveryChoice::RestorePrevious, RecoveryChoice::Quit],
      &[true],
    );
    let actions = ScriptedActions::new(&[Ok(Some(PathBuf::from(
      "D:/somewhere/data/rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
    )))]);

    assert!(!resolve_restore_recovery_loop(
      dir.path(),
      &prompts,
      &actions
    ));
    assert_eq!(actions.calls.get(), 1);
    assert_eq!(
      prompts.asked.borrow().len(),
      2,
      "the still-refusing state is asked again"
    );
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
    assert!(
      !notices[0].contains("will start with it"),
      "a stale decision is never announced as success: {}",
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
