use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use std::path::{Path, PathBuf};

pub(super) struct TempDir(PathBuf);

impl TempDir {
  pub(super) fn new(label: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("rtwiki-ledger-{label}-{}", uuid::Uuid::new_v4()));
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

pub(super) fn record(id: &str, stage: LedgerStage) -> RestoreOperationRecord {
  let mut record = RestoreOperationRecord::accepted(
    id.to_string(),
    "baseline".to_string(),
    format!("restored-{id}"),
    Some("rtwiki-backup-daily".to_string()),
    Some(FIXTURE_PRESERVED.to_string()),
    "2026-12-22T00:00:00.000Z",
  );
  record.stage = stage;
  // A terminal success is only legal once the copy committed and the
  // preserved identity was recorded; these fixtures are about history
  // bookkeeping, so give them that legal shape.
  if stage == LedgerStage::Succeeded {
    record.phase = ExecutionPhase::Verifying;
    record.preserved_filename = Some(FIXTURE_PRESERVED.to_string());
    record.preserved_sha256 = Some("a".repeat(64));
    record.preserved_size = Some(1);
  }
  record
}

/// The durable preservation a restore records before it may copy.
pub(super) fn preserve(ledger: &ControlLedger, id: &str) {
  ledger
    .record_preservation(id, FIXTURE_PRESERVED, &"a".repeat(64), 1, "t")
    .expect("preserved identity");
}

/// An operation that reached the copy stage and then failed: the state
/// exceptional recovery starts from, with the preserved identity durable.
pub(super) fn needing_recovery(ledger: &ControlLedger, id: &str) {
  ledger
    .record_accepted(&record(id, LedgerStage::Accepted))
    .expect("accepted");
  preserve(ledger, id);
  ledger
    .update_stage(id, LedgerStage::Restoring, None, "t0")
    .expect("restoring");
  ledger
    .record_terminal(id, LedgerStage::NeedsRecovery, Some("copy failed"), "t0")
    .expect("needs recovery");
}

/// recovery manifest entry.
pub(super) fn recovering_row(ledger: &ControlLedger, id: &str) -> ManifestEntry {
  ledger
    .record_accepted(&record(id, LedgerStage::Accepted))
    .expect("accepted");
  preserve(ledger, id);
  ledger
    .record_quarantine(id, "rtwiki.restore-quarantine-1", &[], "t0")
    .expect("quarantine plan");
  let entry = ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 1,
    sha256: "aa".repeat(32),
  };
  ledger
    .record_recovery(id, std::slice::from_ref(&entry), "t1")
    .expect("recovery recorded");
  entry
}

// The preservation writer is frozen out of a recovery row: it must never
// overwrite the phase (`recovering` -> `preserving`) while the recovery
// manifest stays, which is exactly the row the reader refuses.

pub(super) fn corrupt_row(dir: &Path, sql: &str) {
  let conn = open_control_connection(&control_ledger_path(dir), true).expect("connection");
  conn.execute_batch(sql).expect("the row is corrupted");
}
