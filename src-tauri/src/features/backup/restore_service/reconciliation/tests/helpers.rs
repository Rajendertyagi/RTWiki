use super::super::*;
use crate::features::backup::restore_service::ledger::{
  ControlLedgerSnapshot, ExecutionPhase, RestoreOperationRecord,
};

pub(super) struct TempDir(std::path::PathBuf);

impl TempDir {
  pub(super) fn new(label: &str) -> Self {
    let dir =
      std::env::temp_dir().join(format!("rtwiki-reconcile-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Self(dir)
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

pub(super) const FIXTURE_PRESERVED: &str =
  "rtwiki.pre-restore-2026-12-22T00-00-00-000Zrtwiki.sqlite";

pub(super) fn operation(
  id: &str,
  stage: LedgerStage,
  original: &str,
  restored: &str,
) -> RestoreOperationRecord {
  let mut record = RestoreOperationRecord::accepted(
    id.to_string(),
    original.to_string(),
    restored.to_string(),
    Some("rtwiki-backup-daily".to_string()),
    Some(FIXTURE_PRESERVED.to_string()),
    "2026-12-22T00:00:00.000Z",
  );
  record.stage = stage;
  // A phase that the stage could not have followed is an unusable record,
  // so fixtures carry the phase the real pipeline would have written.
  record.phase = match stage {
    LedgerStage::Accepted => ExecutionPhase::Accepted,
    LedgerStage::Staged => ExecutionPhase::Staged,
    LedgerStage::Preserving => ExecutionPhase::Preserving,
    LedgerStage::Restoring => ExecutionPhase::Restoring,
    LedgerStage::Verifying | LedgerStage::Succeeded => ExecutionPhase::Verifying,
    // Terminal failure keeps the caller's phase (R2 needs the
    // pre-destructive default); the least destructive one is `accepted`.
    LedgerStage::Failed | LedgerStage::NeedsRecovery => ExecutionPhase::Accepted,
  };
  // The copy/verify stages and a success are only legal after the preserved
  // identity is recorded; the ledger refuses them without it.
  if matches!(
    stage,
    LedgerStage::Restoring | LedgerStage::Verifying | LedgerStage::Succeeded
  ) {
    record.preserved_filename = Some(FIXTURE_PRESERVED.to_string());
    record.preserved_sha256 = Some("a".repeat(64));
    record.preserved_size = Some(1);
  }
  record
}

pub(super) fn snapshot(operations: Vec<RestoreOperationRecord>) -> ControlLedgerRead {
  ControlLedgerRead::Ready(ControlLedgerSnapshot { operations })
}

pub(super) fn dir() -> TempDir {
  TempDir::new("matrix")
}

/// Migrates a real database at the live path and writes `generation`.
pub(super) fn migrated_database(dir: &Path, generation: &str) {
  let database = dir.join(DATABASE_FILENAME);
  let mut conn = rusqlite::Connection::open(&database).expect("db");
  let attachments = dir.join("attachments");
  std::fs::create_dir_all(&attachments).expect("attachments");
  crate::core::db::migrations::run_migrations(&mut conn, &attachments, &SilentLogger)
    .expect("migrations");
  crate::features::settings::repo::write_generation_core(&conn, generation).expect("generation");
}
