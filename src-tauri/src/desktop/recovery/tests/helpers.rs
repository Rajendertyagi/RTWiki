use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::db::DbWorker;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::{
  file_size_and_sha256, ControlLedger, ExecutionPhase, LedgerStage, ManifestEntry,
  RestoreOperationRecord,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::Duration;

pub(super) struct TempDir(PathBuf);

impl TempDir {
  pub(super) fn new() -> Self {
    let path = std::env::temp_dir().join(format!(
      "rtwiki-shell-recovery-test-{}",
      uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&path).expect("temp dir");
    Self(path)
  }

  pub(super) fn path(&self) -> &Path {
    &self.0
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// A data directory startup refuses: no live database, but a preserved copy.
pub(super) fn interrupted_dir() -> TempDir {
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
pub(super) fn settled_leftover_dir() -> TempDir {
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

pub(super) const OLDER_ID: &str = "op-older";
pub(super) const NEWER_ID: &str = "op-newer";
pub(super) const OLDER_ORIGINAL: &str = "generation-older-original";
pub(super) const NEWER_RESTORED: &str = "generation-newer-restored";
const OLDER_PRESERVED: &str = "rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite";
const NEWER_PRESERVED: &str = "rtwiki.pre-restore-2026-06-01T00-00-00-000Zrtwiki.sqlite";
const QUARANTINE: &str = "rtwiki.restore-quarantine-e2e";

pub(super) async fn open_seeded(dir: &Path, title: &str) -> DbWorker {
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
pub(super) async fn preserved_database(
  dir: &Path,
  name: &str,
  title: &str,
  generation: &str,
) -> PathBuf {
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

pub(super) async fn live_title(dir: &Path) -> String {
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

pub(super) fn live_manifest(dir: &Path) -> Vec<ManifestEntry> {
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

pub(super) fn record_preserved(record: &mut RestoreOperationRecord, preserved: &Path) {
  let (size, sha256) = file_size_and_sha256(preserved).expect("preserved identity");
  record.preserved_filename = preserved
    .file_name()
    .map(|name| name.to_string_lossy().into_owned());
  record.preserved_sha256 = Some(sha256);
  record.preserved_size = Some(size);
}

pub(super) struct RecoveryFixture {
  pub(super) dir: TempDir,
  pub(super) older_preserved: PathBuf,
  pub(super) newer_preserved: PathBuf,
}

/// A ledger with two valid unresolved records: the OLDER one (recorded
/// first, so it is not the newest) has an unfinished quarantine, while the
/// newer one has its own preserved identity but no recovery evidence.
/// `newer_original` sets the newer record's original generation, which
/// decides whether reconciliation settles after the older recovery.
pub(super) async fn recovery_fixture(newer_original: &str) -> RecoveryFixture {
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
pub(super) struct RecordingActions<'a> {
  pub(super) data_dir: &'a Path,
  pub(super) logger: &'a dyn crate::core::logging::Logger,
  pub(super) ids: RefCell<Vec<String>>,
}

impl RecoveryActions for RecordingActions<'_> {
  fn recover(&self, operation_id: Option<&str>) -> Result<Option<PathBuf>, String> {
    let operation_id = operation_id.expect("the selected operation is carried to execution");
    self.ids.borrow_mut().push(operation_id.to_string());
    recover_recorded_database(self.data_dir, operation_id, self.logger).map(Some)
  }
}

// The regression the re-audit found: startup selected the OLDER quarantined
// operation while the dialog and execution independently selected the
// newest unresolved one. One selection now drives all three, and recovery
// restores the older operation's preserved snapshot.

pub(super) struct ScriptedPrompts {
  pub(super) choices: RefCell<VecDeque<RecoveryChoice>>,
  pub(super) confirmations: RefCell<VecDeque<bool>>,
  pub(super) asked: RefCell<Vec<String>>,
  pub(super) notices: RefCell<Vec<String>>,
}

impl Default for ScriptedPrompts {
  fn default() -> Self {
    Self::new(&[], &[])
  }
}

impl ScriptedPrompts {
  pub(super) fn new(choices: &[RecoveryChoice], confirmations: &[bool]) -> Self {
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
pub(super) struct ScriptedActions {
  pub(super) outcomes: RefCell<VecDeque<Result<Option<PathBuf>, String>>>,
  pub(super) calls: Cell<usize>,
}

impl ScriptedActions {
  pub(super) fn new(outcomes: &[Result<Option<PathBuf>, String>]) -> Self {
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
