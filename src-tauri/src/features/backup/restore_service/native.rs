//! The native, transactional restore pipeline (plan §8, ADR-061).
//!
//! The live database keeps its filename; its contents are replaced through the
//! SQLite Online Backup API from the validated private staged candidate into an
//! exclusive maintenance connection. SQLite owns the destination write
//! transaction: an unfinished copy rolls back on abandon or crash, a committed
//! copy is the restored database.
//!
//! The previous database is preserved first through the same API, verified,
//! and its exact identity (filename, size, SHA-256) is recorded in the control
//! ledger **before** the copy begins. The expected restored generation `R` is
//! written into the staged candidate before the copy, so it commits with the
//! restore.
//!
//! Active production restore pipeline (ADR-061): `POST /api/backup/restore`
//! runs through `spawn_native_restore_for_operation`. Legacy filesystem-swap
//! code in `perform.rs` remains only for legacy integration tests until
//! Activation Cleanup.

use super::super::backup_gate;
use super::candidate::resolve_backup_candidate;
use super::file_ops::{file_size_and_sha256, RestoreFileOps};
use super::gate::restore_gate;
use super::generation::{read_generation_file, write_generation_into_candidate, GenerationState};
use super::ledger::{ControlLedger, LedgerStage, RestoreOperationRecord};
use super::operation::{RestoreOperation, RestoreSettlement, RestoreStage};
use super::staging::{stage_backup, StageFailure, StagedCandidate};
use super::types::{unique_pre_restore_path, RestoreOutcome};
use super::verify::prove_database;
use crate::core::config::{
  DATABASE_FILENAME, RESTORE_BACKUP_PAGES_PER_STEP, RESTORE_BACKUP_RETRY_BUDGET_MS,
  RESTORE_BACKUP_RETRY_DELAY_MS,
};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use crate::features::settings::repo::{
  new_generation, read_generation_strict, GENERATION_BASELINE,
};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// The outcome of one native restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeRestoreOutcome {
  /// The copy committed and the live database was verified with generation
  /// `R`. The worker stays closed: the process proceeds to controlled
  /// shutdown so no stale write can reach the restored database.
  Restored {
    preserved: PathBuf,
    generation: String,
    /// A busy checkpoint after the commit: the restore is complete and
    /// startup treats it as restored-with-warning.
    checkpoint_warning: Option<String>,
  },
  /// The restore did not happen and the database is serving again (the
  /// worker was reopened after the original was verified).
  Failed {
    detail: String,
    reopen_error: Option<String>,
  },
  /// The database could not be proven to be either side of the restore. It
  /// stays closed and the recorded artifacts are preserved.
  NeedsRecovery { detail: String },
}

fn now_text() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// One restore with the real filesystem and the default retry budget.
#[allow(clippy::too_many_arguments)]
pub async fn perform_native_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  operation_id: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> NativeRestoreOutcome {
  perform_native_restore_with(
    worker,
    data_dir,
    filename,
    operation_id,
    logger,
    now,
    ops,
    deadline,
    Duration::from_millis(RESTORE_BACKUP_RETRY_BUDGET_MS),
  )
  .await
}

/// The pipeline with an explicit BUSY/LOCKED retry budget (tests use a small
/// one; production uses the constant).
#[allow(clippy::too_many_arguments)]
pub async fn perform_native_restore_with(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  operation_id: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  retry_budget: Duration,
) -> NativeRestoreOutcome {
  perform_native_restore_with_status(
    worker,
    data_dir,
    filename,
    operation_id,
    logger,
    now,
    ops,
    deadline,
    retry_budget,
    None,
    true,
  )
  .await
}

#[allow(clippy::too_many_arguments)]
async fn perform_native_restore_with_status(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  operation_id: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  retry_budget: Duration,
  operation: Option<Arc<RestoreOperation>>,
  acquire_permit: bool,
) -> NativeRestoreOutcome {
  // 1. Validate the request before anything starts.
  if data_dir.as_os_str().is_empty() {
    return NativeRestoreOutcome::Failed {
      detail: "there is no data directory".to_string(),
      reopen_error: None,
    };
  }
  let Ok(_source) = resolve_backup_candidate(&data_dir, &filename) else {
    return NativeRestoreOutcome::Failed {
      detail: format!("the backup name '{filename}' is not a file inside backups/"),
      reopen_error: None,
    };
  };
  if uuid::Uuid::parse_str(&operation_id).is_err() {
    return NativeRestoreOutcome::Failed {
      detail: "the operation id is not a UUID".to_string(),
      reopen_error: None,
    };
  }

  // 2. The control ledger through the factory; refuse if it is unusable.
  let ledger = match ControlLedger::open(&data_dir) {
    Ok(ledger) => ledger,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail: format!("restore is disabled: {detail}"),
        reopen_error: None,
      }
    }
  };

  // 3. Duplicate id and active operation, from durable history. An
  // already-accepted record for this same operation means the supervisor
  // recorded acceptance before calling the native pipeline.
  let preaccepted = match ledger.find(&operation_id) {
    Ok(Some(existing)) if existing.stage == LedgerStage::Accepted => Some(existing),
    Ok(Some(existing)) => {
      return NativeRestoreOutcome::Failed {
        detail: format!(
          "the operation {} was already recorded ({})",
          existing.operation_id, existing.stage
        ),
        reopen_error: None,
      }
    }
    Ok(None) => None,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail,
        reopen_error: None,
      }
    }
  };
  if preaccepted.is_none() {
    match ledger.newest_unresolved() {
      Ok(Some(active)) => {
        return NativeRestoreOutcome::Failed {
          detail: format!(
            "another restore ({}) is still unresolved",
            active.operation_id
          ),
          reopen_error: None,
        }
      }
      Ok(None) => {}
      Err(detail) => {
        return NativeRestoreOutcome::Failed {
          detail,
          reopen_error: None,
        }
      }
    }
  }

  // 4. The original generation O.
  let original = match read_original_generation(&worker).await {
    Ok(generation) => generation,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail,
        reopen_error: None,
      }
    }
  };

  // 5. Admission permit (unless the caller's supervisor already holds it),
  //    then the backup lease held through validation and publication.
  let _permit = if acquire_permit {
    match restore_gate().acquire().await {
      Ok(permit) => Some(permit),
      Err(refused) => {
        return NativeRestoreOutcome::Failed {
          detail: format!("restore admission is closed ({:?})", refused.admission),
          reopen_error: None,
        }
      }
    }
  } else {
    None
  };
  let gate_end = Instant::now() + deadline;
  let Some(_backup_lease) = backup_gate()
    .lock_after_interrupt(remaining_until(gate_end))
    .await
  else {
    return NativeRestoreOutcome::Failed {
      detail: "a backup is still running; nothing was changed".to_string(),
      reopen_error: None,
    };
  };
  if !backup_gate()
    .wait_vacuum_idle(remaining_until(gate_end))
    .await
  {
    return NativeRestoreOutcome::Failed {
      detail: "a backup's database read did not stop in time; nothing was changed".to_string(),
      reopen_error: None,
    };
  }

  // 6. Re-read O and re-check the duplicate id under the permit, then record
  //    acceptance durably (or reuse the already-accepted record).
  let original_now = match read_original_generation(&worker).await {
    Ok(generation) => generation,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail,
        reopen_error: None,
      }
    }
  };
  if original_now != original {
    return NativeRestoreOutcome::Failed {
      detail: "the database generation changed while the restore was starting".to_string(),
      reopen_error: None,
    };
  }
  let (original, restored, preserved) = if let Some(existing) = preaccepted {
    (
      existing.original_generation,
      existing.restored_generation,
      unique_pre_restore_path(&data_dir, now),
    )
  } else {
    match ledger.find(&operation_id) {
      Ok(Some(_)) => {
        return NativeRestoreOutcome::Failed {
          detail: "the operation id was recorded by another restore".to_string(),
          reopen_error: None,
        }
      }
      Ok(None) => {}
      Err(detail) => {
        return NativeRestoreOutcome::Failed {
          detail,
          reopen_error: None,
        }
      }
    }
    let restored = new_generation();
    let preserved = unique_pre_restore_path(&data_dir, now);
    let accepted = RestoreOperationRecord::accepted(
      operation_id.clone(),
      original.clone(),
      restored.clone(),
      Some(filename.clone()),
      &now_text(),
    );
    if let Err(err) = ledger.record_accepted(&accepted) {
      return NativeRestoreOutcome::Failed {
        detail: format!("the restore could not be recorded: {err}"),
        reopen_error: None,
      };
    }
    (original, restored, preserved)
  };

  // 8. Stage the candidate privately and validate the exact bytes.
  let staged = match stage_candidate(data_dir.clone(), filename.clone(), logger.clone()).await {
    Ok(staged) => staged,
    Err(detail) => return fail_before_close(&ledger, &operation_id, detail),
  };
  let byte_size = staged.byte_size();
  let candidate = match validate_staged(staged.path().to_path_buf(), logger.clone()).await {
    Ok(candidate) => candidate,
    Err(detail) => return fail_before_close(&ledger, &operation_id, detail),
  };
  if candidate.byte_size != byte_size {
    return fail_before_close(
      &ledger,
      &operation_id,
      "the staged backup changed after it was validated".to_string(),
    );
  }

  // 9. R commits with the copy: write it into the private candidate first.
  let staged_path = staged.path().to_path_buf();
  let restored_for_write = restored.clone();
  match tokio::task::spawn_blocking(move || {
    write_generation_into_candidate(&staged_path, &restored_for_write)
  })
  .await
  {
    Ok(Ok(())) => {}
    Ok(Err(detail)) => return fail_before_close(&ledger, &operation_id, detail),
    Err(join) => {
      return fail_before_close(
        &ledger,
        &operation_id,
        format!("the generation write task failed: {join}"),
      )
    }
  }
  if let Err(err) = ledger.update_stage(&operation_id, LedgerStage::Staged, None, &now_text()) {
    return fail_before_close(&ledger, &operation_id, err.0);
  }

  // 11. Close and drain the worker; confirm closed.
  if let Some(op) = &operation {
    op.note_local(RestoreStage::ClosingDatabase);
  }
  let close_end = Instant::now() + deadline;
  let close = worker.close(remaining_until(close_end)).await;
  if !close.closed {
    let detail = close
      .full_save
      .detail
      .unwrap_or_else(|| "the database worker did not close".to_string());
    let reopen_error = worker
      .reopen(deadline)
      .await
      .err()
      .map(|err| err.to_string());
    if let Some(reopen_err) = reopen_error {
      let msg = format!("{detail} Reopening the database worker also failed ({reopen_err}).");
      let _ = ledger.record_terminal(
        &operation_id,
        LedgerStage::NeedsRecovery,
        Some(&msg),
        &now_text(),
      );
      return NativeRestoreOutcome::NeedsRecovery {
        detail: format!("{msg} Restart RTWiki to recover."),
      };
    }
    return fail_before_close(&ledger, &operation_id, detail);
  }

  if let Some(op) = &operation {
    op.note_local(RestoreStage::PreservingLiveDatabase);
  }
  // 12-18. The maintenance phase on a blocking thread: it is real file I/O
  // and SQLite work, never on an async worker.
  logger.info(
    "Restore maintenance phase starting",
    &[
      ("event", json!("restore_maintenance_start")),
      ("operationId", json!(operation_id)),
    ],
  );
  let inputs = MaintenanceInputs {
    live: data_dir.join(DATABASE_FILENAME),
    pre_restore: preserved.clone(),
    staged: staged.path().to_path_buf(),
    operation_id: operation_id.clone(),
    original: original.clone(),
    restored: restored.clone(),
    ledger: ledger.clone(),
    logger: logger.clone(),
    ops,
    retry_budget,
    now: now_text(),
  };
  let phase = tokio::task::spawn_blocking(move || run_maintenance(inputs)).await;
  let phase = match phase {
    Ok(phase) => phase,
    Err(join) => MaintenanceOutcome::VerifyFailed {
      detail: format!("the restore maintenance task ended abnormally: {join}"),
    },
  };

  settle_maintenance(
    phase,
    &worker,
    &ledger,
    &operation_id,
    &preserved,
    &restored,
    deadline,
  )
  .await
}

/// The pre-close failure: nothing destructive ran, so the worker is still
/// serving. The terminal record is not best-effort: a latched/unwritten ledger
/// means the outcome is not durable, so the settlement becomes needs-recovery.
fn fail_before_close(
  ledger: &ControlLedger,
  operation_id: &str,
  detail: String,
) -> NativeRestoreOutcome {
  match ledger.record_terminal(operation_id, LedgerStage::Failed, Some(&detail), &now_text()) {
    Ok(_) => NativeRestoreOutcome::Failed {
      detail,
      reopen_error: None,
    },
    Err(err) => NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} The restore outcome could not be recorded ({}); restart RTWiki to recover.",
        err.0
      ),
    },
  }
}

async fn read_original_generation(worker: &DbWorker) -> Result<String, String> {
  match worker.submit(|conn| Ok(read_generation_strict(conn))).await {
    Ok(Ok(Some(generation))) => Ok(generation),
    Ok(Ok(None)) => Ok(GENERATION_BASELINE.to_string()),
    Ok(Err(detail)) => Err(detail),
    Err(err) => Err(format!("the restore generation cannot be read: {err}")),
  }
}

async fn stage_candidate(
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
) -> Result<StagedCandidate, String> {
  let source = resolve_backup_candidate(&data_dir, &filename)
    .map_err(|outside| format!("the backup name '{outside}' is not inside backups/"))?;
  match tokio::task::spawn_blocking(move || stage_backup(&data_dir, &source)).await {
    Ok(Ok(staged)) => Ok(staged),
    Ok(Err(StageFailure::PathOutside)) => Err("the backup resolves outside backups/".to_string()),
    Ok(Err(StageFailure::Missing)) => {
      logger.warn(
        "Backup file refused",
        &[
          ("event", json!("backup_validate")),
          ("reason", json!("not-a-file")),
        ],
      );
      Err("the backup file does not exist".to_string())
    }
    Ok(Err(StageFailure::Io(detail))) => Err(format!("the backup could not be staged: {detail}")),
    Err(join) => Err(format!("the staging task failed: {join}")),
  }
}

async fn validate_staged(
  path: PathBuf,
  logger: SharedLogger,
) -> Result<crate::features::backup::models::BackupCandidate, String> {
  match tokio::task::spawn_blocking(move || {
    crate::features::backup::validation::validate_backup_file(&path, logger.as_ref())
  })
  .await
  {
    Ok(crate::features::backup::models::ValidationOutcome::Ok(candidate)) => Ok(candidate),
    Ok(crate::features::backup::models::ValidationOutcome::Err(reason)) => {
      Err(format!("the backup did not pass validation ({reason:?})"))
    }
    Err(join) => Err(format!("the validation task failed: {join}")),
  }
}

// ---------------------------------------------------------------------------
// The maintenance phase (blocking)
// ---------------------------------------------------------------------------

struct MaintenanceInputs {
  live: PathBuf,
  pre_restore: PathBuf,
  staged: PathBuf,
  operation_id: String,
  original: String,
  restored: String,
  ledger: ControlLedger,
  logger: SharedLogger,
  ops: Arc<dyn RestoreFileOps>,
  retry_budget: Duration,
  now: String,
}

#[derive(Debug)]
enum MaintenanceOutcome {
  /// The copy committed and the live database verified as `R`.
  Committed { checkpoint_warning: Option<String> },
  /// The maintenance connection could not be opened: nothing changed.
  Refused { detail: String },
  /// The preserved snapshot failed: the original is untouched.
  SnapshotFailed { detail: String },
  /// The snapshot exists but its identity could not be recorded: the original
  /// is untouched and the copy must not begin.
  PreservationUnrecorded { detail: String },
  /// The copy did not commit and the original generation was proven (or not).
  CopyRefused {
    detail: String,
    original_proven: bool,
  },
  /// The copy committed but the live database could not be proven as `R`.
  VerifyFailed { detail: String },
  /// The copy committed but the maintenance connection did not close.
  CloseFailed { detail: String },
}

/// What one Backup step loop did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackupStepOutcome {
  Done,
  BusyExhausted,
}

/// Runs `Backup::step()` in bounded steps with a bounded BUSY/LOCKED retry.
/// Only [`StepResult::Done`] is success. The `Backup` is dropped here: on Done
/// SQLite commits the destination, on any other return it rolls it back.
pub(super) fn run_backup(
  source: &Connection,
  destination: &mut Connection,
  retry_budget: Duration,
) -> rusqlite::Result<BackupStepOutcome> {
  let backup = Backup::new(source, destination)?;
  let started = Instant::now();
  loop {
    match backup.step(RESTORE_BACKUP_PAGES_PER_STEP)? {
      StepResult::Done => return Ok(BackupStepOutcome::Done),
      StepResult::Busy | StepResult::Locked => {
        if started.elapsed() >= retry_budget {
          // Dropping `backup` abandons the destination transaction.
          return Ok(BackupStepOutcome::BusyExhausted);
        }
        std::thread::sleep(Duration::from_millis(RESTORE_BACKUP_RETRY_DELAY_MS));
      }
      // `More`, and any future non-terminal variant: keep stepping. Only
      // `Done` is success.
      _ => {}
    }
  }
}

/// Copies `source` into `destination` through the SQLite Online Backup API
/// with verified `synchronous = FULL`, `busy_timeout`, `wal_checkpoint(TRUNCATE)`,
/// and a checked `.close()`. Shared by Step 13 (preserved pre-restore snapshot)
/// and exceptional recorded-artifact recovery.
pub(super) fn backup_to_fresh_file(
  source: &Connection,
  destination: &Path,
  retry_budget: Duration,
  label: &str,
) -> Result<(), String> {
  use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};

  let mut dest_conn = Connection::open_with_flags(
    destination,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
  )
  .map_err(|err| format!("{label} cannot be opened: {err}"))?;
  dest_conn
    .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("{label} busy timeout failed: {err}"))?;
  dest_conn
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .map_err(|err| format!("{label} settings failed: {err}"))?;
  let synchronous = read_pragma(&dest_conn, "synchronous");
  if synchronous != Some(SYNCHRONOUS_FULL) {
    return Err(format!(
      "{label} did not take synchronous = FULL (got {synchronous:?})"
    ));
  }
  match run_backup(source, &mut dest_conn, retry_budget) {
    Ok(BackupStepOutcome::Done) => {}
    Ok(BackupStepOutcome::BusyExhausted) => {
      return Err(format!("{label} stayed busy within the retry budget"));
    }
    Err(err) => return Err(format!("{label} failed: {err}")),
  }
  let checkpoint: (i64, i64, i64) = dest_conn
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(|err| format!("{label} checkpoint failed: {err}"))?;
  if checkpoint.0 != 0 {
    return Err(format!(
      "{label} checkpoint stayed busy ({})",
      checkpoint.0
    ));
  }
  dest_conn
    .close()
    .map_err(|(_, err)| format!("{label} did not close: {err}"))
}

/// Maps the SQLite primary result code: 13 is `SQLITE_FULL`, 8 is
/// `SQLITE_READONLY`.
fn primary_code(err: &rusqlite::Error) -> Option<i32> {
  match err {
    rusqlite::Error::SqliteFailure(inner, _) => Some(inner.extended_code & 0xff),
    _ => None,
  }
}

fn is_full(err: &rusqlite::Error) -> bool {
  primary_code(err) == Some(13)
}

fn is_readonly(err: &rusqlite::Error) -> bool {
  primary_code(err) == Some(8)
}

/// Proves the live database is the intact original after an abandoned copy.
fn prove_original(live: &Path, original: &str, logger: &dyn crate::core::logging::Logger) -> bool {
  match prove_database(live, &[original], logger) {
    Ok(_) => true,
    Err(detail) => {
      logger.error(
        "The original database could not be proven after an abandoned restore copy",
        &[
          ("event", json!("restore_original_unproven")),
          ("detail", json!(detail)),
        ],
      );
      false
    }
  }
}

/// Records a non-terminal stage. A failure is returned: before destructive
/// work the caller stops, after it the caller settles as recovery.
fn note_stage(
  ledger: &ControlLedger,
  operation_id: &str,
  stage: LedgerStage,
  now: &str,
) -> Result<(), String> {
  ledger
    .update_stage(operation_id, stage, None, now)
    .map(|_| ())
    .map_err(|err| err.0)
}

fn run_maintenance(inputs: MaintenanceInputs) -> MaintenanceOutcome {
  let MaintenanceInputs {
    live,
    pre_restore,
    staged,
    operation_id,
    original,
    restored,
    ledger,
    logger,
    ops,
    retry_budget,
    now,
  } = inputs;

  let mut maintenance = match ops.open_maintenance(&live) {
    Ok(connection) => connection,
    Err(err) => {
      return MaintenanceOutcome::Refused {
        detail: format!("the restore maintenance connection could not be opened: {err}"),
      }
    }
  };

  let outcome: MaintenanceOutcome = 'phase: {
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Preserving, &now) {
      break 'phase MaintenanceOutcome::Refused { detail };
    }

    // 13. Snapshot the live database to the preserved name through the same
    //     Backup API with verified `synchronous = FULL` and checked `.close()`.
    if let Err(detail) = backup_to_fresh_file(
      maintenance.connection(),
      &pre_restore,
      retry_budget,
      "the preserved snapshot",
    ) {
      break 'phase MaintenanceOutcome::SnapshotFailed { detail };
    }
    // Verify it fully before it is trusted as the preserved identity.
    if let Err(detail) = prove_database(&pre_restore, &[original.as_str()], logger.as_ref()) {
      break 'phase MaintenanceOutcome::SnapshotFailed {
        detail: format!("the preserved snapshot did not verify: {detail}"),
      };
    }
    let (size, sha256) = match file_size_and_sha256(&pre_restore) {
      Ok(identity) => identity,
      Err(err) => {
        break 'phase MaintenanceOutcome::SnapshotFailed {
          detail: format!("the preserved snapshot identity cannot be read: {err}"),
        }
      }
    };
    let preserved_filename = pre_restore
      .file_name()
      .map(|name| name.to_string_lossy().into_owned())
      .unwrap_or_default();
    if let Err(err) =
      ledger.record_preservation(&operation_id, &preserved_filename, &sha256, size, &now)
    {
      break 'phase MaintenanceOutcome::PreservationUnrecorded { detail: err.0 };
    }

    // 14. Restore the immutable staged candidate into the live database.
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Restoring, &now) {
      break 'phase MaintenanceOutcome::PreservationUnrecorded { detail };
    }
    let staged_source = match Connection::open_with_flags(&staged, OpenFlags::SQLITE_OPEN_READ_ONLY)
    {
      Ok(conn) => conn,
      Err(err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: format!("the staged candidate cannot be opened: {err}"),
          original_proven: prove_original(&live, &original, logger.as_ref()),
        }
      }
    };
    let copy = run_backup(&staged_source, maintenance.connection_mut(), retry_budget);
    match copy {
      Ok(BackupStepOutcome::Done) => {}
      Ok(BackupStepOutcome::BusyExhausted) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the restore copy stayed busy within the retry budget; it was rolled back"
            .to_string(),
          original_proven: prove_original(&live, &original, logger.as_ref()),
        }
      }
      Err(err) if is_full(&err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the disk is full; the restore copy was abandoned and rolled back".to_string(),
          original_proven: prove_original(&live, &original, logger.as_ref()),
        }
      }
      Err(err) if is_readonly(&err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: "the database destination is read-only; nothing was written".to_string(),
          original_proven: prove_original(&live, &original, logger.as_ref()),
        }
      }
      Err(err) => {
        break 'phase MaintenanceOutcome::CopyRefused {
          detail: format!("the restore copy failed: {err}"),
          original_proven: prove_original(&live, &original, logger.as_ref()),
        }
      }
    }

    // 15. Verify the live database: the restored generation and every other
    //     proof. A quick_check is not enough.
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Verifying, &now) {
      break 'phase MaintenanceOutcome::VerifyFailed { detail };
    }
    if let Err(detail) = prove_database(&live, &[restored.as_str()], logger.as_ref()) {
      break 'phase MaintenanceOutcome::VerifyFailed {
        detail: format!("the restored database did not verify: {detail}"),
      };
    }

    // 17. Checkpoint (non-fatal).
    let checkpoint_warning = match maintenance.checkpoint_truncate() {
      Ok((0, _, _)) => None,
      Ok((busy, log, checkpointed)) => Some(format!(
        "the post-restore checkpoint stayed busy ({busy}; {log} of {checkpointed} pages)"
      )),
      Err(err) => Some(format!("the post-restore checkpoint failed: {err}")),
    };
    MaintenanceOutcome::Committed { checkpoint_warning }
  };

  match outcome {
    // 18. Close the maintenance connection. On success the worker is never
    //     reopened; a close failure is an uncertain state.
    MaintenanceOutcome::Committed { checkpoint_warning } => match maintenance.close() {
      Ok(()) => MaintenanceOutcome::Committed { checkpoint_warning },
      Err(err) => MaintenanceOutcome::CloseFailed {
        detail: format!(
          "the restore committed but the maintenance connection did not close: {err}"
        ),
      },
    },
    other => {
      let _ = maintenance.close();
      other
    }
  }
}

/// Turns the maintenance phase into the final settlement: terminal history,
/// and the one place that decides whether the worker may reopen.
async fn settle_maintenance(
  phase: MaintenanceOutcome,
  worker: &Arc<DbWorker>,
  ledger: &ControlLedger,
  operation_id: &str,
  preserved: &Path,
  restored: &str,
  deadline: Duration,
) -> NativeRestoreOutcome {
  match phase {
    // Success: the record must be durable, and the worker is never reopened.
    MaintenanceOutcome::Committed { checkpoint_warning } => {
      let detail = checkpoint_warning.as_deref();
      match ledger.record_terminal(operation_id, LedgerStage::Succeeded, detail, &now_text()) {
        Ok(_) => NativeRestoreOutcome::Restored {
          preserved: preserved.to_path_buf(),
          generation: restored.to_string(),
          checkpoint_warning,
        },
        Err(err) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "the restore committed but its outcome could not be recorded ({}); restart RTWiki to recover",
            err.0
          ),
        },
      }
    }
    // Nothing destructive happened: the original is serving, reopen. The
    // terminal record is not best-effort: a latched/unwritten ledger means the
    // outcome is not durable, so the settlement becomes needs-recovery.
    MaintenanceOutcome::Refused { detail }
    | MaintenanceOutcome::SnapshotFailed { detail }
    | MaintenanceOutcome::PreservationUnrecorded { detail } => {
      match ledger.record_terminal(operation_id, LedgerStage::Failed, Some(&detail), &now_text()) {
        Ok(_) => {
          let reopen_error = worker
            .reopen(deadline)
            .await
            .err()
            .map(|err| err.to_string());
          NativeRestoreOutcome::Failed {
            detail,
            reopen_error,
          }
        }
        Err(err) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The restore outcome could not be recorded ({}); restart RTWiki to recover.",
            err.0
          ),
        },
      }
    }
    // The copy did not commit. Reopen only when the original was proven.
    MaintenanceOutcome::CopyRefused {
      detail,
      original_proven,
    } => {
      if original_proven {
        match ledger.record_terminal(
          operation_id,
          LedgerStage::Failed,
          Some(&detail),
          &now_text(),
        ) {
          Ok(_) => {
            let reopen_error = worker
              .reopen(deadline)
              .await
              .err()
              .map(|err| err.to_string());
            NativeRestoreOutcome::Failed {
              detail,
              reopen_error,
            }
          }
          Err(err) => NativeRestoreOutcome::NeedsRecovery {
            detail: format!(
              "{detail} The restore outcome could not be recorded ({}); restart RTWiki to recover.",
              err.0
            ),
          },
        }
      } else {
        match ledger.record_terminal(
          operation_id,
          LedgerStage::NeedsRecovery,
          Some(&detail),
          &now_text(),
        ) {
          Ok(_) => NativeRestoreOutcome::NeedsRecovery {
            detail: format!(
              "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
            ),
          },
          Err(err) => NativeRestoreOutcome::NeedsRecovery {
            detail: format!(
              "{detail} The original database could not be proven intact and the restore outcome could not be recorded ({}); the recovery copies were preserved. Restart RTWiki to recover.",
              err.0
            ),
          },
        }
      }
    }
    // Committed but not proven, or not closed: stay closed, keep the record.
    MaintenanceOutcome::VerifyFailed { detail } | MaintenanceOutcome::CloseFailed { detail } => {
      match ledger.record_terminal(
        operation_id,
        LedgerStage::NeedsRecovery,
        Some(&detail),
        &now_text(),
      ) {
        Ok(_) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!("{detail} RTWiki keeps the database closed; restart it to recover."),
        },
        Err(err) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The restore outcome could not be recorded ({}); RTWiki keeps the database closed; restart it to recover.",
            err.0
          ),
        },
      }
    }
  }
}

/// A restore that must also stop the process once it succeeded or needs
/// recovery: the same shutdown-signal contract the existing supervisor has.
#[allow(clippy::too_many_arguments)]
pub async fn perform_native_restore_and_signal(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  operation_id: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  shutdown_signal: CancellationToken,
) -> NativeRestoreOutcome {
  let outcome = perform_native_restore(
    worker,
    data_dir,
    filename,
    operation_id,
    logger,
    now,
    ops,
    deadline,
  )
  .await;
  if !matches!(outcome, NativeRestoreOutcome::Failed { .. }) {
    shutdown_signal.cancel();
  }
  outcome
}

/// A read of the live database's generation used by tests and the pipeline's
/// callers.
pub fn live_generation(path: &Path) -> GenerationState {
  read_generation_file(path)
}

/// Runs the native restore pipeline under the same supervisor/operation
/// plumbing as the legacy path. The HTTP route stays inactive; activation is a
/// one-call switch to this function.
#[allow(clippy::too_many_arguments)]
pub fn spawn_native_restore_for_operation(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  operation: Arc<RestoreOperation>,
) {
  let supervised = Arc::clone(&operation);
  let supervisor = tokio::spawn(async move {
    // Hold the admission permit for the whole settlement, like the legacy
    // supervisor. The permit is released only after the terminal record is
    // durable.
    let _permit = match restore_gate().acquire().await {
      Ok(permit) => permit,
      Err(_refused) => {
        let settlement = RestoreSettlement::Finished(RestoreOutcome::Err(
          super::types::RestoreFailure::AdmissionClosed,
        ));
        supervised.note_local(settlement.stage());
        supervised.settle(settlement.clone());
        let history_settled = super::operation::finish_restore_operation(&supervised).await;
        supervised.complete(history_settled);
        return;
      }
    };

    let operation_id = supervised.id().to_string();
    supervised.note_local(RestoreStage::Validating);
    let outcome = perform_native_restore_with_status(
      worker,
      data_dir,
      filename,
      operation_id,
      logger.clone(),
      now,
      ops,
      deadline,
      Duration::from_millis(RESTORE_BACKUP_RETRY_BUDGET_MS),
      Some(Arc::clone(&supervised)),
      false,
    )
    .await;
    let settlement = match outcome {
      NativeRestoreOutcome::Restored { preserved, .. } => {
        let _ = supervised.pre_restore(&preserved);
        supervised.worker_state(super::operation::JournalWorkerState::Closed);
        logger.info(
          "Database restored from backup",
          &[
            ("event", json!("restore_written")),
            ("operationId", json!(supervised.id())),
          ],
        );
        RestoreSettlement::Finished(RestoreOutcome::Ok {
          pre_restore_path: preserved,
        })
      }
      NativeRestoreOutcome::Failed {
        detail,
        reopen_error,
      } => {
        supervised.worker_state(if reopen_error.is_some() {
          super::operation::JournalWorkerState::Closed
        } else {
          super::operation::JournalWorkerState::Reopened
        });
        let failure = super::types::RestoreFailure::SwapFailed {
          detail,
          reopen_error,
        };
        logger.warn(
          "Restore refused",
          &[
            ("event", json!("restore_refused")),
            ("kind", json!(failure.kind())),
          ],
        );
        RestoreSettlement::Finished(RestoreOutcome::Err(failure))
      }
      NativeRestoreOutcome::NeedsRecovery { detail } => {
        supervised.worker_state(super::operation::JournalWorkerState::Closed);
        logger.error(
          "Restore needs recovery",
          &[("event", json!("restore_needs_recovery"))],
        );
        RestoreSettlement::NeedsRecovery { detail }
      }
    };
    // Mirror terminal stage in memory for the status surface, persist durably,
    // signal shutdown if needed, and only then wake waiters.
    supervised.note_local(settlement.stage());
    supervised.settle_silent(settlement.clone());
    let history_settled = super::operation::finish_restore_operation(&supervised).await;
    if !matches!(settlement, RestoreSettlement::Finished(RestoreOutcome::Err(_))) {
      shutdown_signal.cancel();
    }
    supervised.complete(history_settled);
  });
  operation.adopt_supervisor(supervisor);
  super::operation::register_restore_supervisor(&operation);
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::backup_service::create_backup;
  use crate::features::backup::models::BackupSlot;
  use crate::features::backup::restore_service::file_ops::{
    MaintenanceConnection, RealRestoreFileOps,
  };
  use crate::features::backup::restore_service::ledger::{
    inspect_control_ledger, ControlLedgerRead,
  };
  use rusqlite::backup::Backup;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-native-{label}-{}", uuid::Uuid::new_v4()));
      std::fs::create_dir_all(&dir).expect("temp dir");
      Self(dir)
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

  /// A live, migrated database with one page, and a validated backup slot of
  /// it. The worker is open, exactly as the route reaches the pipeline.
  async fn fixture(label: &str) -> (TempDir, Arc<DbWorker>) {
    let dir = TempDir::new(label);
    let worker = Arc::new(
      DbWorker::start(
        dir.path().join(DATABASE_FILENAME),
        dir.path().join("attachments"),
        create_console_logger(),
      )
      .await
      .expect("worker starts"),
    );
    worker
      .submit(|conn| {
        conn.execute(
          "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
           VALUES ('page-1', 'Kept', 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
          [],
        )?;
        Ok(())
      })
      .await
      .expect("seed page");
    create_backup(
      &worker,
      dir.path(),
      BackupSlot::Daily,
      create_console_logger().as_ref(),
    )
    .await
    .expect("backup");
    (dir, worker)
  }

  fn operation_id() -> String {
    uuid::Uuid::new_v4().to_string()
  }

  /// E1: the normal path restores, writes R, keeps the preserved snapshot and
  /// deliberately leaves the worker closed.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn e1_a_normal_restore_commits_the_restored_generation_and_keeps_the_worker_closed() {
    let (dir, worker) = fixture("e1").await;
    let data_dir = dir.path().to_path_buf();
    let logger = create_console_logger();
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      data_dir.clone(),
      "rtwiki-backup-daily".to_string(),
      operation_id(),
      logger,
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    let NativeRestoreOutcome::Restored {
      preserved,
      generation,
      checkpoint_warning,
    } = outcome
    else {
      panic!("the restore must commit: {outcome:?}");
    };
    // The preserved snapshot is the verified original, not deleted, and the
    // ledger recorded its exact identity.
    assert!(preserved.is_file(), "the previous database is kept");
    let (preserved_size, preserved_sha256) =
      super::super::file_ops::file_size_and_sha256(&preserved).expect("preserved identity");
    // The live database carries R and its content.
    assert_eq!(
      live_generation(&data_dir.join(DATABASE_FILENAME)),
      GenerationState::Value(generation.clone())
    );
    let conn = Connection::open(data_dir.join(DATABASE_FILENAME)).expect("live opens");
    let title: String = conn
      .query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |row| {
        row.get(0)
      })
      .expect("the restored page");
    assert_eq!(title, "Kept");
    drop(conn);
    // The worker is never reopened after a successful restore.
    assert!(worker.is_shutdown(), "a successful restore keeps it closed");
    // The ledger has one terminal success.
    match inspect_control_ledger(&data_dir) {
      ControlLedgerRead::Ready(snapshot) => {
        assert_eq!(snapshot.operations.len(), 1);
        assert_eq!(snapshot.operations[0].stage, LedgerStage::Succeeded);
        assert_eq!(snapshot.operations[0].restored_generation, generation);
        assert_eq!(snapshot.operations[0].preserved_size, Some(preserved_size));
        assert_eq!(
          snapshot.operations[0].preserved_sha256.as_deref(),
          Some(preserved_sha256.as_str())
        );
      }
      other => panic!("{other:?}"),
    }
    assert!(
      checkpoint_warning.is_none(),
      "the post-commit checkpoint is clean here: {checkpoint_warning:?}"
    );
  }

  /// E10 (failure half): a maintenance connection that cannot open is an
  /// ordinary failure, and the worker serves again.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn e10_a_refused_maintenance_connection_reopens_the_worker() {
    let (dir, worker) = fixture("e10").await;
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      operation_id(),
      create_console_logger(),
      chrono::Utc::now(),
      Arc::new(RefusingMaintenanceOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    assert!(
      matches!(outcome, NativeRestoreOutcome::Failed { .. }),
      "{outcome:?}"
    );
    assert!(!worker.is_shutdown(), "the worker serves again");
    let probe = worker
      .submit(|conn| {
        Ok(conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?)
      })
      .await
      .expect("the reopened worker serves");
    assert_eq!(probe, 1);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
  }

  /// E2/E4: an abandoned mid-copy backup rolls back completely - every row and
  /// BLOB is the original, and nothing of the source remains.
  #[test]
  fn e2_an_abandoned_mid_copy_backup_rolls_back_to_the_original() {
    let dir = TempDir::new("e2");
    let live = dir.path().join("live.sqlite");
    let source = dir.path().join("source.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch(
          "PRAGMA journal_mode = WAL;
           CREATE TABLE payload (id INTEGER PRIMARY KEY, body BLOB);
           INSERT INTO payload (id, body) VALUES (1, x'0102');
           CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
           INSERT INTO settings (key, value) VALUES ('restore.generation', '\"generation-original\"');",
        )
        .expect("live schema");
    }
    {
      let conn = Connection::open(&source).expect("source");
      conn
        .execute_batch(
          "CREATE TABLE payload (id INTEGER PRIMARY KEY, body BLOB);
           CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
           INSERT INTO settings (key, value) VALUES ('restore.generation', '\"generation-restored\"');
           WITH RECURSIVE seq(n) AS (SELECT 2 UNION ALL SELECT n + 1 FROM seq WHERE n < 400)
           INSERT INTO payload (id, body) SELECT n, randomblob(8192) FROM seq;",
        )
        .expect("source schema");
    }
    let source_conn = Connection::open(&source).expect("source read");
    {
      let mut destination = Connection::open(&live).expect("destination");
      let backup = Backup::new(&source_conn, &mut destination).expect("backup");
      // A partial copy only.
      for _ in 0..3 {
        let _ = backup.step(1).expect("step");
      }
      // Abandon without completion: `sqlite3_backup_finish` rolls back the
      // destination transaction (a crash leaves the same rollback to SQLite's
      // recovery, which the committed spike evidence covers).
      drop(backup);
    }
    let conn = Connection::open(&live).expect("reopen");
    let rows: i64 = conn
      .query_row("SELECT count(*) FROM payload", [], |row| row.get(0))
      .expect("rows");
    assert_eq!(rows, 1, "the partial copy left nothing behind");
    let body: Vec<u8> = conn
      .query_row("SELECT body FROM payload WHERE id = 1", [], |row| {
        row.get(0)
      })
      .expect("body");
    assert_eq!(body, vec![1, 2]);
    let integrity: String = conn
      .query_row("PRAGMA integrity_check", [], |row| row.get(0))
      .expect("integrity");
    assert_eq!(integrity, "ok");
    // E4: the uncommitted restored generation was discarded; the original one
    // is still the database's identity.
    let generation: String = conn
      .query_row(
        "SELECT value FROM settings WHERE key = 'restore.generation'",
        [],
        |row| row.get(0),
      )
      .expect("generation");
    assert_eq!(generation, "\"generation-original\"");
  }

  /// E5: committed WAL content that is not checkpointed is captured by the
  /// Backup API snapshot.
  #[test]
  fn e5_the_snapshot_captures_committed_wal_content() {
    let dir = TempDir::new("e5");
    let live = dir.path().join("live.sqlite");
    let snapshot = dir.path().join("snapshot.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch(
          "PRAGMA journal_mode = WAL;
           PRAGMA wal_autocheckpoint = 0;
           CREATE TABLE note (id INTEGER PRIMARY KEY, body TEXT);
           INSERT INTO note (id, body) VALUES (1, 'committed in the WAL');",
        )
        .expect("wal write");
      // Still in the WAL: the main file alone does not hold the row yet.
      let wal = live.with_file_name("live.sqlite-wal");
      assert!(wal.is_file() && std::fs::metadata(&wal).expect("wal").len() > 0);

      let mut destination = Connection::open(&snapshot).expect("snapshot");
      assert_eq!(
        run_backup(&conn, &mut destination, Duration::from_millis(500)).expect("snapshot"),
        BackupStepOutcome::Done
      );
      destination
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .expect("checkpoint");
    }
    let conn = Connection::open(&snapshot).expect("snapshot read");
    let body: String = conn
      .query_row("SELECT body FROM note WHERE id = 1", [], |row| row.get(0))
      .expect("the WAL row is in the snapshot");
    assert_eq!(body, "committed in the WAL");
  }

  /// The maintenance connection is read-write **without create**: a restore
  /// can never bring a database into existence.
  #[test]
  fn the_maintenance_connection_never_creates_a_database() {
    let dir = TempDir::new("no-create");
    let missing = dir.path().join("missing.sqlite");
    assert!(MaintenanceConnection::open(&missing).is_err());
    assert!(!missing.exists(), "no empty database is ever created");
  }

  /// E7: a destination that cannot grow is a typed SQLITE_FULL, and the
  /// destination transaction is abandoned.
  #[test]
  fn e7_a_full_destination_is_a_typed_full_outcome() {
    let dir = TempDir::new("e7");
    let live = dir.path().join("live.sqlite");
    let source = dir.path().join("source.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB); INSERT INTO t (body) VALUES (x'00');")
        .expect("live schema");
    }
    {
      let conn = Connection::open(&source).expect("source");
      conn
        .execute_batch(
          "CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
           WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 100)
           INSERT INTO t (body) SELECT randomblob(4096) FROM seq;",
        )
        .expect("source schema");
    }
    let source_conn = Connection::open(&source).expect("source read");
    let mut destination = Connection::open(&live).expect("destination");
    let pages: i64 = destination
      .query_row("PRAGMA page_count", [], |row| row.get(0))
      .expect("pages");
    destination
      .pragma_update(None, "max_page_count", pages)
      .expect("cap growth");
    let err = run_backup(&source_conn, &mut destination, Duration::from_millis(100))
      .expect_err("the copy cannot grow");
    assert!(is_full(&err), "expected SQLITE_FULL: {err:?}");
    // The destination was rolled back to its one row.
    let rows: i64 = destination
      .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
      .expect("rows");
    assert_eq!(rows, 1);
  }

  /// E8: a held write lock makes the copy BUSY; the retry is bounded and the
  /// destination is unchanged.
  #[test]
  fn e8_busy_is_retried_only_within_the_budget() {
    let dir = TempDir::new("e8");
    let live = dir.path().join("live.sqlite");
    let source = dir.path().join("source.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch(
          "PRAGMA journal_mode = WAL;
           CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
           INSERT INTO t (body) VALUES (x'00');",
        )
        .expect("live schema");
    }
    {
      let conn = Connection::open(&source).expect("source");
      conn
        .execute_batch(
          "CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
           WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 50)
           INSERT INTO t (body) SELECT randomblob(2048) FROM seq;",
        )
        .expect("source schema");
    }
    let blocker = Connection::open(&live).expect("blocker");
    blocker
      .execute_batch("BEGIN IMMEDIATE")
      .expect("hold the write lock");
    let source_conn = Connection::open(&source).expect("source read");
    let mut destination = Connection::open(&live).expect("destination");
    // SQLite's busy timeout would retry internally; this test wants the
    // bounded step loop, so the handler is effectively off.
    destination
      .busy_timeout(Duration::from_millis(1))
      .expect("short busy timeout");
    let started = std::time::Instant::now();
    let outcome = run_backup(&source_conn, &mut destination, Duration::from_millis(150))
      .expect("busy is not an error");
    assert_eq!(outcome, BackupStepOutcome::BusyExhausted);
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "the retry is bounded, not a hang: {:?}",
      started.elapsed()
    );
    blocker.execute_batch("ROLLBACK").expect("release");
    let rows: i64 = destination
      .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
      .expect("rows");
    assert_eq!(rows, 1, "the destination is unchanged");
  }

  /// E9: a read-only destination is a typed refusal, nothing written.
  #[test]
  fn e9_a_read_only_destination_is_refused() {
    let dir = TempDir::new("e9");
    let live = dir.path().join("live.sqlite");
    let source = dir.path().join("source.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
        .expect("live schema");
    }
    {
      let conn = Connection::open(&source).expect("source");
      conn
        .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1),(2),(3);")
        .expect("source schema");
    }
    let source_conn = Connection::open(&source).expect("source read");
    let mut destination = Connection::open_with_flags(&live, OpenFlags::SQLITE_OPEN_READ_ONLY)
      .expect("read-only destination");
    match run_backup(&source_conn, &mut destination, Duration::from_millis(50)) {
      Err(err) => assert!(is_readonly(&err), "expected SQLITE_READONLY: {err:?}"),
      Ok(outcome) => panic!("a read-only destination cannot be written: {outcome:?}"),
    }
    drop(destination);
    let conn = Connection::open(&live).expect("verify");
    let rows: i64 = conn
      .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
      .expect("rows");
    assert_eq!(rows, 1, "nothing was written");
  }

  /// E13: a reader keeps the post-commit checkpoint busy; the restore is
  /// still committed (restored-with-warning), and the journal is committed.
  #[test]
  fn e13_a_busy_checkpoint_after_commit_does_not_undo_the_commit() {
    let dir = TempDir::new("e13");
    let live = dir.path().join("live.sqlite");
    {
      let conn = Connection::open(&live).expect("live");
      conn
        .execute_batch(
          "PRAGMA journal_mode = WAL;
           CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
           INSERT INTO t (body) VALUES (x'0102');",
        )
        .expect("schema");
    }
    // An old reader keeps a snapshot open, so TRUNCATE cannot run.
    let reader = Connection::open(&live).expect("reader");
    reader
      .execute_batch("BEGIN; SELECT count(*) FROM t;")
      .expect("open read transaction");
    let maintenance = MaintenanceConnection::open(&live).expect("maintenance");
    // Commit a change that leaves frames in the WAL.
    maintenance
      .connection()
      .execute_batch("INSERT INTO t (body) VALUES (x'0304')")
      .expect("committed write");
    let (busy, _, _) = maintenance.checkpoint_truncate().expect("checkpoint runs");
    assert_ne!(busy, 0, "the reader keeps the checkpoint busy");
    // The committed data is still there and the commit is not undone.
    let rows: i64 = maintenance
      .connection()
      .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
      .expect("rows");
    assert_eq!(rows, 2);
    maintenance.close().expect("close");
    reader.execute_batch("ROLLBACK").expect("release reader");
  }

  /// A maintenance seam that refuses to open, as a locked or read-only data
  /// directory would.
  #[derive(Debug, Default, Clone, Copy)]
  struct RefusingMaintenanceOps;

  impl RestoreFileOps for RefusingMaintenanceOps {
    fn exists(&self, path: &Path) -> bool {
      path.exists()
    }
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
      std::fs::rename(from, to)
    }
    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
      super::super::file_ops::durable_copy(from, to)
    }
    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
      std::fs::remove_file(path)
    }
    fn open_maintenance(
      &self,
      _path: &Path,
    ) -> Result<MaintenanceConnection, super::super::file_ops::MaintenanceError> {
      Err(super::super::file_ops::MaintenanceError::NotVerified(
        "injected: the maintenance connection is unavailable".to_string(),
      ))
    }
  }
}
