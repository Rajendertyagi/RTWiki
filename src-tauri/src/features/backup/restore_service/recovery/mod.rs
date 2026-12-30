//! Recorded-artifact recovery for an interrupted or uncertain restore
//! (ADR-061, plan §3.6 / C2).
//!
//! Startup refuses when the control ledger or live database is unsettled; the
//! desktop shell then runs recorded recovery from here, headless:
//!
//! - Reads the exact preserved artifact recorded for the operation the one
//!   authoritative selection chose in `data/restore-control.sqlite` (never
//!   guessing the newest file by name).
//! - Records a durable quarantine manifest before moving any live files aside
//!   (nothing is deleted), restores the verified recorded snapshot into the
//!   live path through the SQLite Online Backup API, proves the restored
//!   database, and resolves the ledger record atomically.

mod manifest;

use super::ledger::{
  inspect_control_ledger_offline, ControlLedger, ControlLedgerRead, ControlLedgerSnapshot,
  LedgerStage, ManifestEntry, RestoreOperationRecord,
};
use super::native::restore_into_destination_file;
use super::types::with_suffix;
use super::verify::{prove_database_connection_with_migrations, prove_database_with_migrations};
use crate::core::config::DATABASE_FILENAME;
use crate::core::db::inspect::{open_for_inspection, InspectOpen};
use crate::core::db::migrations::{MigrationDef, MIGRATIONS};
use crate::core::logging::Logger;
use crate::features::backup::validation::SchemaValidationPolicy;
use manifest::{current_live_manifest, ensure_quarantined_and_verified, preserve_live_path_files};
use std::path::{Path, PathBuf};

/// The complete set of files SQLite associates with the live database: the
/// database, its WAL sidecars, and a rollback journal (a database in rollback
/// mode, or one interrupted mid-transaction, leaves `-journal`). SQLite
/// documents that a database and its hot journal must stay together for
/// automatic crash recovery, so quarantine planning and live-path preservation
/// both use this one set and the files always move together.
pub(in crate::features::backup::restore_service) const LIVE_DATABASE_SUFFIXES: [&str; 4] =
  ["", "-wal", "-shm", "-journal"];

/// Subdirectory of the recovery quarantine that preserves live-path files
/// found after the quarantine was verified (the destination of an interrupted
/// recovery). Files there are recorded with their identity and never deleted.
const LIVE_PATH_QUARANTINE_SUBDIR: &str = "live-path";

// (Legacy journal+rename recovery removed from production; the recorded-
// artifact recovery below is the only production path.)

fn timestamp() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// Recorded recovery (C2, plan §3.6)
// ---------------------------------------------------------------------------

/// The exact artifact the control ledger recorded for the operation the one
/// authoritative selection chose. Nothing here is inferred from directory
/// listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRecovery {
  pub operation_id: String,
  pub preserved_filename: String,
  pub preserved_sha256: String,
  pub preserved_size: u64,
  /// The generation the preserved snapshot must carry (the original `O`).
  pub expected_generation: String,
  pub quarantine_filename: Option<String>,
  pub manifest: Option<Vec<ManifestEntry>>,
}

/// Whether one unresolved operation records that its recovery has started or
/// is pending: an unfinished quarantine, or a `needs_recovery` outcome whose
/// last phase may already have been destructive or which recorded an artifact.
///
/// A pre-destructive `needs_recovery` operation with no artifact is
/// deliberately not evidence: the matrix settles it as an unsuccessful restore
/// when the original database proves intact, and recovery has nothing recorded
/// to restore.
fn carries_recovery_evidence(operation: &RestoreOperationRecord) -> bool {
  let quarantine_unfinished =
    operation.quarantine_filename.is_some() || operation.manifest.is_some();
  let recovery_pending = operation.stage == LedgerStage::NeedsRecovery
    && (operation.recovery_manifest.is_some()
      || !operation.phase.is_pre_destructive()
      || operation.preserved_filename.is_some());
  quarantine_unfinished || recovery_pending
}

/// The one authoritative recovery selection over a ledger snapshot: the
/// unresolved operation whose recovery must run before the live database may
/// be opened. Startup reconciliation, the recovery dialog and recovery
/// execution all derive their operation from this function (or from the
/// operation id it produced), so they can never disagree.
///
/// Every unresolved operation is inspected, not only the newest: an older
/// row's unfinished quarantine still pinned live files byte-for-byte. Several
/// operations with recovery evidence are ambiguous - nothing safely orders
/// their preserved snapshots - so the selection refuses instead of guessing.
pub fn select_recovery_operation(
  snapshot: &ControlLedgerSnapshot,
) -> Result<Option<&RestoreOperationRecord>, String> {
  let mut candidates = snapshot
    .operations
    .iter()
    .filter(|operation| operation.stage.is_unresolved())
    .filter(|operation| carries_recovery_evidence(operation));
  let Some(selected) = candidates.next() else {
    return Ok(None);
  };
  let others: Vec<&str> = candidates
    .map(|operation| operation.operation_id.as_str())
    .collect();
  if others.is_empty() {
    return Ok(Some(selected));
  }
  let mut ids = vec![selected.operation_id.as_str()];
  ids.extend(others);
  Err(format!(
    "more than one unresolved restore operation records recovery evidence ({}); refusing to guess which preserved database to recover",
    ids.join(", ")
  ))
}

/// The recorded preserved identity of one operation. `Err` when the record
/// does not carry the full artifact identity (filename, SHA-256 and byte size):
/// recovery then refuses rather than selecting another file.
fn recorded_identity(operation: &RestoreOperationRecord) -> Result<RecordedRecovery, String> {
  match (
    &operation.preserved_filename,
    &operation.preserved_sha256,
    operation.preserved_size,
  ) {
    (Some(preserved_filename), Some(preserved_sha256), Some(preserved_size)) => {
      Ok(RecordedRecovery {
        operation_id: operation.operation_id.clone(),
        preserved_filename: preserved_filename.clone(),
        preserved_sha256: preserved_sha256.clone(),
        preserved_size,
        expected_generation: operation.original_generation.clone(),
        quarantine_filename: operation.quarantine_filename.clone(),
        manifest: operation.manifest.clone(),
      })
    }
    _ => Err(format!(
      "restore operation {} is unresolved but recorded no complete preserved database identity",
      operation.operation_id
    )),
  }
}

/// Reads the recorded recovery plan for the operation the one authoritative
/// selection chose. `Err` when the ledger cannot be trusted, the selection is
/// ambiguous, or the selected operation does not record the full preserved
/// artifact identity: recovery then refuses rather than selecting another file.
pub fn recorded_recovery(data_dir: &Path) -> Result<Option<RecordedRecovery>, String> {
  match inspect_control_ledger_offline(data_dir) {
    ControlLedgerRead::Absent => Ok(None),
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => Err(format!(
      "the restore control ledger cannot be read ({detail}); recovery refuses to guess"
    )),
    ControlLedgerRead::Ready(snapshot) => match select_recovery_operation(&snapshot)? {
      Some(operation) => recorded_identity(operation).map(Some),
      None => Ok(None),
    },
  }
}

/// The recorded recovery identity of exactly `operation_id` - the operation
/// startup's decision named (or the dialog's selection produced). Execution is
/// handed that id and reads it by id; it never selects again, so a ledger that
/// changed since the dialog cannot redirect recovery to another snapshot.
pub fn recorded_recovery_for(
  data_dir: &Path,
  operation_id: &str,
) -> Result<RecordedRecovery, String> {
  match inspect_control_ledger_offline(data_dir) {
    ControlLedgerRead::Absent => Err(format!(
      "restore operation {operation_id} is not recorded; refusing to recover a different database"
    )),
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => Err(format!(
      "the restore control ledger cannot be read ({detail}); recovery refuses to guess"
    )),
    ControlLedgerRead::Ready(snapshot) => {
      let operation = snapshot.find(operation_id).ok_or_else(|| {
        format!(
          "restore operation {operation_id} is not recorded; refusing to recover a different database"
        )
      })?;
      if !operation.stage.is_unresolved() {
        return Err(format!(
          "restore operation {operation_id} is already settled ({})",
          operation.stage
        ));
      }
      recorded_identity(operation)
    }
  }
}

/// Recovers the exact recorded database of `operation_id` (plan §3.6):
/// quarantine the current files file by file against a durable manifest, verify
/// the quarantine, then restore the recorded snapshot into the destination
/// through the Backup API. Interruption at any step resumes from the same
/// recorded artifacts; another preserved file is never selected.
///
/// Returns the preserved artifact that was restored.
pub fn recover_recorded_database(
  data_dir: &Path,
  operation_id: &str,
  logger: &dyn Logger,
) -> Result<PathBuf, String> {
  recover_recorded_database_with_migrations(data_dir, operation_id, MIGRATIONS, logger)
}

/// Testable core of [`recover_recorded_database`] accepting an explicit
/// `migrations` registry. Uses [`SchemaValidationPolicy::CurrentOrHistorical`]
/// so a preserved snapshot from an earlier schema prefix can be recovered at
/// startup before `DbWorker` applies pending migrations.
pub(crate) fn recover_recorded_database_with_migrations(
  data_dir: &Path,
  operation_id: &str,
  migrations: &[MigrationDef],
  logger: &dyn Logger,
) -> Result<PathBuf, String> {
  let plan = recorded_recovery_for(data_dir, operation_id)?;
  let ledger = ControlLedger::open_existing(data_dir)?;
  let preserved = data_dir.join(&plan.preserved_filename);
  // 1. Open the preserved snapshot ONCE through the unified non-mutating
  //    inspector first, then verify unrecorded sidecars, recorded identity
  //    (byte size, SHA-256), and integrity/generation while that single
  //    `InspectConnection` guard is held. The same connection drives the
  //    native Backup API copy below (no second open or copy).
  let preserved_insp = match open_for_inspection(&preserved) {
    InspectOpen::Ready(insp) => insp,
    InspectOpen::Missing => {
      return Err("the recorded preserved database is missing; nothing was changed".to_string());
    }
    InspectOpen::EmptyFile | InspectOpen::CorruptHeader(_) => {
      return Err(
        "the recorded preserved database did not verify (NotADatabase); nothing was changed"
          .to_string(),
      );
    }
    InspectOpen::IoOrLockError(detail) => {
      return Err(format!(
        "the recorded preserved database cannot be opened ({detail}); nothing was changed"
      ));
    }
  };
  for suffix in LIVE_DATABASE_SUFFIXES
    .iter()
    .copied()
    .filter(|s| !s.is_empty())
  {
    let sidecar = with_suffix(&preserved, suffix);
    match sidecar.try_exists() {
      Ok(true) => {
        return Err(format!(
          "the recorded preserved database {} has an unrecorded {suffix} sidecar; refusing to trust or recover from it",
          plan.preserved_filename
        ));
      }
      Ok(false) => {}
      Err(err) => {
        return Err(format!(
          "the recorded preserved database {} sidecar ({suffix}) cannot be checked ({err}); nothing was changed",
          plan.preserved_filename
        ));
      }
    }
  }
  let (actual_size, actual_sha256) =
    super::file_ops::file_size_and_sha256(&preserved).map_err(|err| {
      format!("the recorded preserved database cannot be read ({err}); nothing was changed")
    })?;
  if actual_size != plan.preserved_size || actual_sha256 != plan.preserved_sha256 {
    return Err(format!(
      "the recorded preserved database {} does not match its recorded size/SHA-256 identity; nothing was changed",
      plan.preserved_filename
    ));
  }
  prove_database_connection_with_migrations(
    preserved_insp.conn(),
    &[plan.expected_generation.as_str()],
    migrations,
    SchemaValidationPolicy::CurrentOrHistorical,
    logger,
  )
  .map_err(|detail| {
    format!("the recorded preserved database did not verify ({detail}); nothing was changed")
  })?;

  // 2. The quarantine location and file list are durable before the first move.
  //    A half-recorded quarantine state fails closed instead of overwriting.
  let (quarantine_name, manifest) = match (plan.quarantine_filename, plan.manifest) {
    (Some(name), Some(manifest)) => (name, manifest),
    (None, None) => {
      let name = format!(
        "rtwiki.restore-quarantine-{}",
        uuid::Uuid::new_v4().simple()
      );
      let manifest = current_live_manifest(data_dir)?;
      ledger
        .record_quarantine(&plan.operation_id, &name, &manifest, &timestamp())
        .map_err(|err| err.0)?;
      (name, manifest)
    }
    (Some(_), None) | (None, Some(_)) => {
      return Err(
        "the recovery quarantine record is incomplete (missing name or manifest); refusing to overwrite it"
          .to_string(),
      );
    }
  };
  let quarantine = data_dir.join(&quarantine_name);
  std::fs::create_dir_all(&quarantine)
    .map_err(|err| format!("the recovery quarantine cannot be created: {err}"))?;

  // 3/4. File by file, resuming: each quarantined file is verified once (no
  // duplicate hash pass on resume), missing files are moved after identity
  // verification, and unexpected extra files in the quarantine are refused.
  ensure_quarantined_and_verified(data_dir, &quarantine, &manifest)?;

  // 5. Now that `ensure_quarantined_and_verified` proved the original live
  //    files are safely quarantined, enter the distinct recovery phase and
  //    preserve every file still at the live path (an interrupted attempt's
  //    destination) into the quarantine's `live-path` subdirectory. A phase
  //    marker alone never authorizes deletion: these files are moved with a
  //    recorded identity, never removed, so the Backup API copy runs over an
  //    empty destination and stays idempotent across crashes. Never skip
  //    restoration based on an existing file that merely happens to carry
  //    generation O (H2).
  let live = data_dir.join(DATABASE_FILENAME);
  preserve_live_path_files(&ledger, &plan.operation_id, data_dir, &quarantine)?;
  restore_into_destination_file(
    preserved_insp.conn(),
    &live,
    std::time::Duration::from_millis(crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS),
    "the recovery destination",
  )?;
  drop(preserved_insp);
  prove_database_with_migrations(
    &live,
    &[plan.expected_generation.as_str()],
    migrations,
    SchemaValidationPolicy::CurrentOrHistorical,
    logger,
  )
  .map_err(|detail| {
    format!("the recovered database did not verify ({detail}); the recovery record is kept")
  })?;

  // 7. Clear the recovery marker atomically: the operation becomes terminal
  // unsuccessful (the original generation is back).
  ledger
    .resolve_terminal(
      &plan.operation_id,
      LedgerStage::Failed,
      Some("recovered the recorded database at startup"),
      &timestamp(),
    )
    .map_err(|err| {
      format!(
        "the recovered database is live but its outcome could not be recorded ({}); restart RTWiki",
        err.0
      )
    })?;
  logger.info(
    &format!(
      "Recovered restore operation {} from its recorded database",
      plan.operation_id
    ),
    &[],
  );
  Ok(preserved)
}

#[cfg(test)]
mod tests;
