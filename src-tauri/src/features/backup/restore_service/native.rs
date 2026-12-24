//! The native, transactional restore pipeline (plan Â§8, ADR-061).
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
use super::operation::{JournalWorkerState, RestoreOperation, RestoreSettlement, RestoreStage};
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
use crate::features::backup::BackupGuard;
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
///
/// Every variant carries the backup lease (`lease`). The lease is taken once,
/// at step 4, and travels with the outcome instead of being dropped at the
/// step-16 boundary: the restore task holds it continuously through the
/// durable terminal settlement and the `GatePhase` publication, and drops it
/// **last** (`R10-C1`). It is `None` only on a refusal that happened before
/// the lease existed (steps 1-3).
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
    /// The backup lease, held continuously since step 4 and dropped last.
    lease: Option<BackupGuard<'static>>,
  },
  /// The restore did not happen and the database is serving again (the
  /// worker was reopened after the original was verified), or it was never
  /// closed in the first place.
  Failed {
    detail: String,
    reopen_error: Option<String>,
    /// The worker's real state after the failure: untouched and serving, or
    /// closed and successfully reopened. A failed reopen settles as
    /// [`Self::NeedsRecovery`] instead, so `Closed` is never reported here.
    worker_state: JournalWorkerState,
    /// The backup lease, held continuously since step 4 and dropped last.
    lease: Option<BackupGuard<'static>>,
  },
  /// The database could not be proven to be either side of the restore. It
  /// stays closed and the recorded artifacts are preserved.
  NeedsRecovery {
    detail: String,
    /// The backup lease, held continuously since step 4 and dropped last.
    lease: Option<BackupGuard<'static>>,
  },
}

impl std::fmt::Debug for NativeRestoreOutcome {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Restored {
        preserved,
        generation,
        checkpoint_warning,
        ..
      } => f
        .debug_struct("Restored")
        .field("preserved", preserved)
        .field("generation", generation)
        .field("checkpoint_warning", checkpoint_warning)
        .finish_non_exhaustive(),
      Self::Failed {
        detail,
        reopen_error,
        worker_state,
        ..
      } => f
        .debug_struct("Failed")
        .field("detail", detail)
        .field("reopen_error", reopen_error)
        .field("worker_state", worker_state)
        .finish_non_exhaustive(),
      Self::NeedsRecovery { detail, .. } => f
        .debug_struct("NeedsRecovery")
        .field("detail", detail)
        .finish_non_exhaustive(),
    }
  }
}

fn now_text() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

async fn open_ledger_async(data_dir: PathBuf) -> Result<ControlLedger, String> {
  // Pre-spawn blocking guard: registered BEFORE the spawn so a cancelled
  // task can never let wait_blocking_idle() observe zero while this body
  // is still queued (R9-F6, NEW-8).
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ControlLedger::open_existing(&data_dir)
  })
  .await
  .map_err(|join| format!("the control ledger task failed: {join}"))?
}

async fn find_operation_async(
  ledger: ControlLedger,
  operation_id: String,
) -> Result<Option<RestoreOperationRecord>, String> {
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ledger.find(&operation_id)
  })
  .await
  .map_err(|join| format!("the control ledger lookup task failed: {join}"))?
}

async fn newest_unresolved_async(
  ledger: ControlLedger,
) -> Result<Option<RestoreOperationRecord>, String> {
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ledger.newest_unresolved()
  })
  .await
  .map_err(|join| format!("the control ledger lookup task failed: {join}"))?
}

async fn record_accepted_async(
  ledger: ControlLedger,
  record: RestoreOperationRecord,
) -> Result<(), String> {
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ledger.record_accepted(&record).map_err(|err| err.0)
  })
  .await
  .map_err(|join| format!("the control ledger write task failed: {join}"))?
}

async fn update_stage_async(
  ledger: ControlLedger,
  operation_id: String,
  stage: LedgerStage,
  detail: Option<String>,
  now: String,
) -> Result<bool, String> {
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ledger
      .update_stage(&operation_id, stage, detail.as_deref(), &now)
      .map_err(|err| err.0)
  })
  .await
  .map_err(|join| format!("the control ledger stage task failed: {join}"))?
}

async fn record_terminal_async(
  ledger: ControlLedger,
  operation_id: String,
  stage: LedgerStage,
  detail: Option<String>,
  now: String,
) -> Result<bool, String> {
  let _blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    ledger
      .record_terminal(&operation_id, stage, detail.as_deref(), &now)
      .map_err(|err| err.0)
  })
  .await
  .map_err(|join| format!("the control ledger terminal task failed: {join}"))?
}

/// The pipeline with an explicit BUSY/LOCKED retry budget (tests use a small
/// one; production uses the constant).
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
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
) -> NativeRestoreOutcome {
  // 1. Validate the request before anything starts.
  if data_dir.as_os_str().is_empty() {
    return NativeRestoreOutcome::Failed {
      detail: "there is no data directory".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
    };
  }
  let Ok(_source) = resolve_backup_candidate(&data_dir, &filename) else {
    return NativeRestoreOutcome::Failed {
      detail: format!("the backup name '{filename}' is not a file inside backups/"),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
    };
  };
  if uuid::Uuid::parse_str(&operation_id).is_err() {
    return NativeRestoreOutcome::Failed {
      detail: "the operation id is not a UUID".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
    };
  }

  // 2. The control ledger through the factory; refuse if it is unusable.
  let ledger = match open_ledger_async(data_dir.clone()).await {
    Ok(ledger) => ledger,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail: format!("restore is disabled: {detail}"),
        reopen_error: None,
        worker_state: JournalWorkerState::Open,

        lease: None,
      }
    }
  };

  // 3. Duplicate id and active operation, from durable history. An
  // already-accepted record for this same operation means the supervisor
  // recorded acceptance before calling the native pipeline.
  let preaccepted = match find_operation_async(ledger.clone(), operation_id.clone()).await {
    Ok(Some(existing)) if existing.stage == LedgerStage::Accepted => Some(existing),
    Ok(Some(existing)) => {
      return NativeRestoreOutcome::Failed {
        detail: format!(
          "the operation {} was already recorded ({})",
          existing.operation_id, existing.stage
        ),
        reopen_error: None,
        worker_state: JournalWorkerState::Open,

        lease: None,
      }
    }
    Ok(None) => None,
    Err(detail) => {
      return NativeRestoreOutcome::Failed {
        detail,
        reopen_error: None,
        worker_state: JournalWorkerState::Open,

        lease: None,
      }
    }
  };
  if preaccepted.is_none() {
    match newest_unresolved_async(ledger.clone()).await {
      Ok(Some(active)) => {
        return NativeRestoreOutcome::Failed {
          detail: format!(
            "another restore ({}) is still unresolved",
            active.operation_id
          ),
          reopen_error: None,
          worker_state: JournalWorkerState::Open,

          lease: None,
        }
      }
      Ok(None) => {}
      Err(detail) => {
        return NativeRestoreOutcome::Failed {
          detail,
          reopen_error: None,
          worker_state: JournalWorkerState::Open,

          lease: None,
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
        worker_state: JournalWorkerState::Open,

        lease: None,
      }
    }
  };

  // 5. Admission was claimed non-blockingly by the gate-owned restore task
  //    (`spawn_native_restore_for_operation`, NR1); the pipeline no longer
  //    acquires the gate permit. The backup lease is taken here and travels
  //    inside the outcome so it is held continuously through settlement and
  //    released last (R10-C1).
  let gate_end = Instant::now() + deadline;
  let Some(lease) = backup_gate()
    .lock_after_interrupt(remaining_until(gate_end))
    .await
  else {
    return NativeRestoreOutcome::Failed {
      detail: "a backup is still running; nothing was changed".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,
      lease: None,
    };
  };
  if !backup_gate()
    .wait_vacuum_idle(remaining_until(gate_end))
    .await
  {
    return NativeRestoreOutcome::Failed {
      detail: "a backup's database read did not stop in time; nothing was changed".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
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
        worker_state: JournalWorkerState::Open,

        lease: None,
      }
    }
  };
  if original_now != original {
    return NativeRestoreOutcome::Failed {
      detail: "the database generation changed while the restore was starting".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
    };
  }
  let (original, restored, preserved) = if let Some(existing) = preaccepted {
    if existing.original_generation != original_now {
      return fail_before_close(
        &ledger,
        &operation_id,
        "the database generation changed while the restore was starting".to_string(),
      )
      .await;
    }
    (
      existing.original_generation,
      existing.restored_generation,
      unique_pre_restore_path(&data_dir, now),
    )
  } else {
    match find_operation_async(ledger.clone(), operation_id.clone()).await {
      Ok(Some(_)) => {
        return NativeRestoreOutcome::Failed {
          detail: "the operation id was recorded by another restore".to_string(),
          reopen_error: None,
          worker_state: JournalWorkerState::Open,

          lease: None,
        }
      }
      Ok(None) => {}
      Err(detail) => {
        return NativeRestoreOutcome::Failed {
          detail,
          reopen_error: None,
          worker_state: JournalWorkerState::Open,

          lease: None,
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
    if let Err(err) = record_accepted_async(ledger.clone(), accepted).await {
      return NativeRestoreOutcome::Failed {
        detail: format!("the restore could not be recorded: {err}"),
        reopen_error: None,
        worker_state: JournalWorkerState::Open,

        lease: None,
      };
    }
    (original, restored, preserved)
  };

  // 8. Stage the candidate privately and validate the exact bytes (including
  //    recorded SHA-256 and WAL page-size compatibility before closing DbWorker).
  let staged = match stage_candidate(data_dir.clone(), filename.clone(), logger.clone()).await {
    Ok(staged) => staged,
    Err(detail) => return fail_before_close(&ledger, &operation_id, detail).await,
  };
  let byte_size = staged.byte_size();
  let expected_sha256 = staged.sha256().to_string();
  let candidate = match validate_staged(staged.path().to_path_buf(), logger.clone()).await {
    Ok(candidate) => candidate,
    Err(detail) => return fail_before_close(&ledger, &operation_id, detail).await,
  };
  let staged_for_hash = staged.path().to_path_buf();
  let (actual_size, actual_sha256) = {
    // Pre-spawn blocking guard: constructed BEFORE the spawn, moved in.
    let _blocking = restore_gate().begin_blocking();
    match tokio::task::spawn_blocking(move || {
      let _blocking = _blocking;
      file_size_and_sha256(&staged_for_hash)
    })
    .await
    {
      Ok(Ok(identity)) => identity,
      Ok(Err(err)) => {
        return fail_before_close(
          &ledger,
          &operation_id,
          format!("the staged backup identity cannot be read: {err}"),
        )
        .await
      }
      Err(join) => {
        return fail_before_close(
          &ledger,
          &operation_id,
          format!("the staged backup verification task failed: {join}"),
        )
        .await
      }
    }
  };
  if candidate.byte_size != byte_size
    || actual_size != byte_size
    || actual_sha256 != expected_sha256
  {
    return fail_before_close(
      &ledger,
      &operation_id,
      "the staged backup changed after it was validated".to_string(),
    )
    .await;
  }
  if let Err(detail) = verify_page_size_compatibility(&worker, staged.path().to_path_buf()).await {
    return fail_before_close(&ledger, &operation_id, detail).await;
  }

  // 9. R commits with the copy: write it into the private candidate first.
  let staged_path = staged.path().to_path_buf();
  let restored_for_write = restored.clone();
  let _blocking = restore_gate().begin_blocking();
  match tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    write_generation_into_candidate(&staged_path, &restored_for_write)
  })
  .await
  {
    Ok(Ok(())) => {}
    Ok(Err(detail)) => return fail_before_close(&ledger, &operation_id, detail).await,
    Err(join) => {
      return fail_before_close(
        &ledger,
        &operation_id,
        format!("the generation write task failed: {join}"),
      )
      .await
    }
  }
  if let Err(err) = update_stage_async(
    ledger.clone(),
    operation_id.clone(),
    LedgerStage::Staged,
    None,
    now_text(),
  )
  .await
  {
    return fail_before_close(&ledger, &operation_id, err).await;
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
    let live = data_dir.join(DATABASE_FILENAME);
    return reopen_and_settle_failed(
      detail,
      false,
      &worker,
      &ledger,
      &operation_id,
      Some(lease),
      &live,
      &original,
      &logger,
      deadline,
    )
    .await;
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
  // The guard is constructed BEFORE the spawn and moved into the closure, so a
  // cancellation can never let `wait_blocking_idle()` observe zero while this
  // body is still queued or running (R10-C1).
  let _blocking = restore_gate().begin_blocking();
  let phase = tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    run_maintenance(inputs)
  })
  .await;
  let phase = match phase {
    Ok(phase) => phase,
    Err(join) => MaintenanceOutcome::VerifyFailed {
      detail: format!("the restore maintenance task ended abnormally: {join}"),
    },
  };

  let live = data_dir.join(DATABASE_FILENAME);
  settle_maintenance(
    phase,
    &worker,
    &ledger,
    &operation_id,
    Some(lease),
    &live,
    &preserved,
    &original,
    &restored,
    &logger,
    deadline,
  )
  .await
}

/// SQLite Online Backup API (`sqlite3_backup_step`) fails with
/// `SQLITE_READONLY` if the destination is in WAL mode and its `page_size`
/// differs from the source. Check compatibility before closing `DbWorker`.
async fn verify_page_size_compatibility(worker: &DbWorker, staged: PathBuf) -> Result<(), String> {
  let live_page_size = worker
    .submit(|conn| Ok(crate::core::db::pragmas::read_pragma(conn, "page_size")))
    .await
    .map_err(|err| format!("the live database page size cannot be read: {err}"))?
    .ok_or_else(|| "the live database reported no page_size".to_string())?;
  // Guarded before the spawn: the staged page-size read is blocking work the
  // shutdown must be able to wait for (R10-C1).
  let _blocking = restore_gate().begin_blocking();
  let staged_page_size = tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    let conn = Connection::open_with_flags(&staged, OpenFlags::SQLITE_OPEN_READ_ONLY)
      .map_err(|err| format!("the staged backup cannot be opened to read page_size: {err}"))?;
    crate::core::db::pragmas::read_pragma(&conn, "page_size")
      .ok_or_else(|| "the staged backup reported no page_size".to_string())
  })
  .await
  .map_err(|join| format!("the staged page_size check failed: {join}"))??;
  if live_page_size != staged_page_size {
    return Err(format!(
      "the backup page size ({staged_page_size}) does not match the live database page size ({live_page_size}); SQLite Online Backup requires matching page sizes in WAL mode"
    ));
  }
  Ok(())
}

/// The pre-close failure: nothing destructive ran, so the worker is still
/// serving. The terminal record is not best-effort: a latched/unwritten ledger
/// means the outcome is not durable, so the settlement becomes needs-recovery.
async fn fail_before_close(
  ledger: &ControlLedger,
  operation_id: &str,
  detail: String,
) -> NativeRestoreOutcome {
  match record_terminal_async(
    ledger.clone(),
    operation_id.to_string(),
    LedgerStage::Failed,
    Some(detail.clone()),
    now_text(),
  )
  .await
  {
    Ok(_) => NativeRestoreOutcome::Failed {
      detail,
      reopen_error: None,
      worker_state: JournalWorkerState::Open,

      lease: None,
    },
    Err(err) => NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} The restore outcome could not be recorded ({err}); restart RTWiki to recover."
      ),

      lease: None,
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
  let _blocking = restore_gate().begin_blocking();
  match tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    stage_backup(&data_dir, &source)
  })
  .await
  {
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
  // Guarded before the spawn: staging validation is blocking work the shutdown
  // must be able to wait for (R10-C1).
  let _blocking = restore_gate().begin_blocking();
  match tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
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

/// Restores a connection's previous `busy_timeout` when dropped, so every
/// exit path - success, error and `?` - leaves the connection as it was found.
/// It derefs to the connection, so the guarded scope reads like the original.
struct BusyTimeoutRestore<'a> {
  connection: &'a mut Connection,
  previous: Option<i64>,
}

impl<'a> BusyTimeoutRestore<'a> {
  /// Captures the current timeout and takes the connection for the scope.
  fn new(connection: &'a mut Connection) -> Self {
    let previous = crate::core::db::pragmas::read_pragma(connection, "busy_timeout");
    Self {
      connection,
      previous,
    }
  }
}

impl std::ops::Deref for BusyTimeoutRestore<'_> {
  type Target = Connection;

  fn deref(&self) -> &Connection {
    self.connection
  }
}

impl std::ops::DerefMut for BusyTimeoutRestore<'_> {
  fn deref_mut(&mut self) -> &mut Connection {
    self.connection
  }
}

impl Drop for BusyTimeoutRestore<'_> {
  fn drop(&mut self) {
    if let Some(previous) = self.previous {
      let _ = self
        .connection
        .busy_timeout(Duration::from_millis(previous.max(0) as u64));
    }
  }
}

/// Runs `Backup::step()` in bounded steps with a bounded BUSY/LOCKED retry.
/// Only [`StepResult::Done`] is success. Caps the destination connection's
/// internal `busy_timeout` for the duration of the backup so a single step
/// cannot overshoot `retry_budget`, and restores the previous `busy_timeout`
/// on every exit path through [`BusyTimeoutRestore`].
/// The `Backup` is dropped before returning: on Done SQLite commits the
/// destination, on any other return it rolls it back.
pub(super) fn run_backup(
  source: &Connection,
  destination: &mut Connection,
  retry_budget: Duration,
) -> rusqlite::Result<BackupStepOutcome> {
  let step_busy = retry_budget.min(Duration::from_millis(RESTORE_BACKUP_RETRY_DELAY_MS));
  // Declared before the `Backup` so it drops after it: the transaction is
  // settled first, then the timeout is restored.
  let mut restore = BusyTimeoutRestore::new(destination);
  restore.busy_timeout(step_busy)?;
  let backup = Backup::new(source, &mut restore)?;
  let deadline = std::time::Instant::now() + retry_budget;
  loop {
    match backup.step(RESTORE_BACKUP_PAGES_PER_STEP)? {
      StepResult::Done => return Ok(BackupStepOutcome::Done),
      StepResult::Busy | StepResult::Locked => {
        let now = std::time::Instant::now();
        if now >= deadline {
          // Dropping `backup` abandons the destination transaction.
          return Ok(BackupStepOutcome::BusyExhausted);
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(RESTORE_BACKUP_RETRY_DELAY_MS)));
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
  // The guard restores the connection's previous timeout on every exit path,
  // including the `?`s below (a stepped timeout must never outlive its step).
  let mut restore = BusyTimeoutRestore::new(&mut dest_conn);
  restore
    .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("{label} busy timeout failed: {err}"))?;
  restore
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .map_err(|err| format!("{label} settings failed: {err}"))?;
  let synchronous = read_pragma(&restore, "synchronous");
  if synchronous != Some(SYNCHRONOUS_FULL) {
    return Err(format!(
      "{label} did not take synchronous = FULL (got {synchronous:?})"
    ));
  }
  match run_backup(source, &mut restore, retry_budget) {
    Ok(BackupStepOutcome::Done) => {}
    Ok(BackupStepOutcome::BusyExhausted) => {
      return Err(format!("{label} stayed busy within the retry budget"));
    }
    Err(err) => return Err(format!("{label} failed: {err}")),
  }
  let checkpoint: (i64, i64, i64) = restore
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
      Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .map_err(|err| format!("{label} checkpoint failed: {err}"))?;
  if checkpoint.0 != 0 {
    return Err(format!("{label} checkpoint stayed busy ({})", checkpoint.0));
  }
  // The timeout is restored before the connection is consumed by `close`.
  drop(restore);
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
    // 13. Snapshot the live database to the preserved name through the same
    //     Backup API with verified `synchronous = FULL` and checked `.close()`.
    //     The snapshot only READS the live database and writes a NEW file; it
    //     changes nothing at the live path. The durable phase therefore stays
    //     pre-destructive until the snapshot's exact identity is recorded, so
    //     a failure here leaves an untouched original that startup can settle
    //     instead of demanding a recovery artifact that was never created.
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
    // This write is the durable point that turns the snapshot into the
    // preserved identity (and the phase into `preserving`): from here a
    // replacement attempt may start, and a later failure requires recovery.
    if let Err(err) =
      ledger.record_preservation(&operation_id, &preserved_filename, &sha256, size, &now)
    {
      break 'phase MaintenanceOutcome::PreservationUnrecorded { detail: err.0 };
    }

    // 14. Restore the immutable staged candidate into the live database.
    if let Err(detail) = note_stage(&ledger, &operation_id, LedgerStage::Restoring, &now) {
      break 'phase MaintenanceOutcome::VerifyFailed { detail };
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
    // 18. Close the maintenance connection on EVERY path. On success the worker
    //     is never reopened; on any path a close failure is an uncertain state
    //     that must never reopen `DbWorker` alongside an unclosed handle.
    MaintenanceOutcome::Committed { checkpoint_warning } => match maintenance.close() {
      Ok(()) => MaintenanceOutcome::Committed { checkpoint_warning },
      Err(err) => MaintenanceOutcome::CloseFailed {
        detail: format!(
          "the restore committed but the maintenance connection did not close: {err}"
        ),
      },
    },
    other => match maintenance.close() {
      Ok(()) => other,
      Err(err) => MaintenanceOutcome::CloseFailed {
        detail: format!(
          "the restore did not commit and the maintenance connection did not close: {err}"
        ),
      },
    },
  }
}

/// Proves the original database (if not already proven), reopens `DbWorker`
/// using `OpenExisting`, and only classifies the restore as an ordinary
/// `Failed` outcome after confirmed worker readiness and durable ledger
/// recording. Any proof, reopen, or ledger failure settles as `NeedsRecovery`.
#[allow(clippy::too_many_arguments)]
async fn reopen_and_settle_failed(
  detail: String,
  already_proven: bool,
  worker: &Arc<DbWorker>,
  ledger: &ControlLedger,
  operation_id: &str,
  lease: Option<BackupGuard<'static>>,
  live: &Path,
  original: &str,
  logger: &SharedLogger,
  deadline: Duration,
) -> NativeRestoreOutcome {
  let proven = if already_proven {
    true
  } else {
    let live = live.to_path_buf();
    let original = original.to_string();
    let logger = Arc::clone(logger);
    // Guarded before the spawn: proving the original is blocking work the
    // shutdown must be able to wait for (R10-C1).
    let _blocking = restore_gate().begin_blocking();
    tokio::task::spawn_blocking(move || {
      let _blocking = _blocking;
      prove_original(&live, &original, logger.as_ref())
    })
    .await
    .unwrap_or(false)
  };
  if !proven {
    let msg = format!("{detail} The original database could not be proven intact.");
    return match record_terminal_async(
      ledger.clone(),
      operation_id.to_string(),
      LedgerStage::NeedsRecovery,
      Some(msg.clone()),
      now_text(),
    )
    .await
    {
      Ok(_) => NativeRestoreOutcome::NeedsRecovery {
        detail: format!(
          "{msg} The recovery copies were preserved. Restart RTWiki to recover."
        ),
      lease,
      },
      Err(err) => NativeRestoreOutcome::NeedsRecovery {
        detail: format!(
          "{msg} The restore outcome could not be recorded ({err}); the recovery copies were preserved. Restart RTWiki to recover."
        ),
      lease,
      },
    };
  }
  if let Err(reopen_err) = worker.reopen_fenced(deadline).await {
    let msg = format!("{detail} Reopening the database worker failed ({reopen_err}).");
    return match record_terminal_async(
      ledger.clone(),
      operation_id.to_string(),
      LedgerStage::NeedsRecovery,
      Some(msg.clone()),
      now_text(),
    )
    .await
    {
      Ok(_) => NativeRestoreOutcome::NeedsRecovery {
        detail: format!("{msg} RTWiki keeps the database closed; restart it to recover."),
      lease,
      },
      Err(err) => NativeRestoreOutcome::NeedsRecovery {
        detail: format!(
          "{msg} The restore outcome could not be recorded ({err}); RTWiki keeps the database closed; restart it to recover."
        ),
      lease,
      },
    };
  }
  match record_terminal_async(
    ledger.clone(),
    operation_id.to_string(),
    LedgerStage::Failed,
    Some(detail.clone()),
    now_text(),
  )
  .await
  {
    Ok(_) => {
      // G4: the terminal `Failed` record is durable, so ONLY NOW may the
      // worker leave `FencedOpen` and start serving. Before this point the
      // database is open and verified but fenced: `submit()` refuses with
      // `WorkerShutdown`. A panic or cancellation between the durable write
      // and this promotion closes from `FencedOpen` without ever becoming a
      // serving worker.
      if let Err(promote_err) = worker.enable_serving() {
        return NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The outcome is recorded but the worker could not resume serving ({promote_err}); restart RTWiki to recover."
          ),
          lease,
        };
      }
      NativeRestoreOutcome::Failed {
        detail,
        reopen_error: None,
        worker_state: JournalWorkerState::Reopened,
        lease,
      }
    }
    Err(err) => NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} The restore outcome could not be recorded ({err}); restart RTWiki to recover."
      ),
      lease,
    },
  }
}

/// Turns the maintenance phase into the final settlement: terminal history,
/// and the one place that decides whether the worker may reopen.
#[allow(clippy::too_many_arguments)]
async fn settle_maintenance(
  phase: MaintenanceOutcome,
  worker: &Arc<DbWorker>,
  ledger: &ControlLedger,
  operation_id: &str,
  lease: Option<BackupGuard<'static>>,
  live: &Path,
  preserved: &Path,
  original: &str,
  restored: &str,
  logger: &SharedLogger,
  deadline: Duration,
) -> NativeRestoreOutcome {
  match phase {
    // Success: the record must be durable, and the worker is never reopened.
    MaintenanceOutcome::Committed { checkpoint_warning } => {
      match record_terminal_async(
        ledger.clone(),
        operation_id.to_string(),
        LedgerStage::Succeeded,
        checkpoint_warning.clone(),
        now_text(),
      )
      .await
      {
        Ok(_) => NativeRestoreOutcome::Restored {
          preserved: preserved.to_path_buf(),
          generation: restored.to_string(),
          checkpoint_warning,
        lease,
        },
        Err(err) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "the restore committed but its outcome could not be recorded ({err}); restart RTWiki to recover"
          ),
        lease,
        },
      }
    }
    // Nothing destructive happened: prove the original database before
    // reopening, confirm worker readiness, and record terminal failure.
    MaintenanceOutcome::Refused { detail }
    | MaintenanceOutcome::SnapshotFailed { detail }
    | MaintenanceOutcome::PreservationUnrecorded { detail } => {
      reopen_and_settle_failed(
        detail,
        false,
        worker,
        ledger,
        operation_id,
        lease,
        live,
        original,
        logger,
        deadline,
      )
      .await
    }
    // The copy did not commit. Reopen only when the original was proven.
    MaintenanceOutcome::CopyRefused {
      detail,
      original_proven,
    } => {
      if original_proven {
        reopen_and_settle_failed(
          detail,
          true,
          worker,
          ledger,
          operation_id,
          lease,
          live,
          original,
          logger,
          deadline,
        )
        .await
      } else {
        match record_terminal_async(
          ledger.clone(),
          operation_id.to_string(),
          LedgerStage::NeedsRecovery,
          Some(detail.clone()),
          now_text(),
        )
        .await
        {
          Ok(_) => NativeRestoreOutcome::NeedsRecovery {
            detail: format!(
              "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
            ),
          lease,
          },
          Err(err) => NativeRestoreOutcome::NeedsRecovery {
            detail: format!(
              "{detail} The original database could not be proven intact and the restore outcome could not be recorded ({err}); the recovery copies were preserved. Restart RTWiki to recover."
            ),
          lease,
          },
        }
      }
    }
    // Committed but not proven, or not closed: stay closed, keep the record.
    MaintenanceOutcome::VerifyFailed { detail } | MaintenanceOutcome::CloseFailed { detail } => {
      match record_terminal_async(
        ledger.clone(),
        operation_id.to_string(),
        LedgerStage::NeedsRecovery,
        Some(detail.clone()),
        now_text(),
      )
      .await
      {
        Ok(_) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!("{detail} RTWiki keeps the database closed; restart it to recover."),
        lease,
        },
        Err(err) => NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The restore outcome could not be recorded ({err}); RTWiki keeps the database closed; restart it to recover."
          ),
        lease,
        },
      }
    }
  }
}

/// A read of the live database's generation used by tests and the pipeline's
/// callers.
pub fn live_generation(path: &Path) -> GenerationState {
  read_generation_file(path)
}

/// The one restore task the gate owns (`P2-T6`, Group A).
///
/// This is the single handle the route registers in the gate's slot: it runs
/// admission, acceptance, the native pipeline and settlement inline, so there
/// is exactly one `JoinHandle` per restore and no second supervisor to adopt
/// (`SUPERVISOR`/`adopt_supervisor`/`join_restore_supervisor` are gone).
///
/// Admission is claimed **non-blockingly** as the task's first action
/// (`try_acquire`): a task that finds the gate busy refuses at once instead of
/// parking behind a permit it may never receive, so the slot-first
/// registration cannot strand a queued task.
///
/// Settlement (steps 17-19): the backup lease travels inside
/// [`NativeRestoreOutcome`] and is released **last** - after the durable
/// terminal record and the `GatePhase::Settled` publication - so the lease is
/// held continuously through settlement (`R10-C1`).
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
  tokio::spawn(native_restore_task(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_signal,
    now,
    ops,
    deadline,
    operation,
  ));
}

/// The restore task body: admission, acceptance handoff, pipeline and
/// settlement inline. The route stores this task's handle in the gate's slot
/// ([`start_native_restore_operation`]); [`spawn_native_restore_for_operation`]
/// spawns the same body for callers that register it themselves.
#[allow(clippy::too_many_arguments)]
async fn native_restore_task(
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
  // 3. Admission: non-blocking, the task's first action. A refusal here is
  //    the typed terminal settlement, not a queued wait.
  let _permit = match restore_gate().try_acquire() {
    Ok(permit) => permit,
    Err(_refused) => {
      let settlement = RestoreSettlement::Finished(RestoreOutcome::Err(
        super::types::RestoreFailure::AdmissionClosed,
      ));
      supervised.note_local(settlement.stage());
      supervised.settle_silent(settlement.clone());
      // The single terminal writer: returns the EFFECTIVE settlement.
      let effective = super::operation::finish_restore_operation(&supervised, settlement).await;
      restore_gate().publish_settled(effective.clone());
      if !matches!(
        effective,
        RestoreSettlement::Finished(RestoreOutcome::Err(_))
      ) {
        shutdown_signal.cancel();
      }
      supervised.complete();
      // The refusal settled: go Idle carrying the last settlement recorded
      // (`F3`: never clearing `last` on a refusal).
      restore_gate().publish_idle_with(Some(effective));
      return;
    }
  };

  restore_gate().publish_restoring();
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
  )
  .await;

  // Destructure so the backup lease travels with the settlement: it is held
  // here until after the durable settlement and the publication, then
  // dropped last (R10-C1).
  let (settlement, lease) = match outcome {
    NativeRestoreOutcome::Restored {
      preserved, lease, ..
    } => {
      let _ = supervised.pre_restore(&preserved);
      supervised.worker_state(JournalWorkerState::Closed);
      logger.info(
        "Database restored from backup",
        &[
          ("event", json!("restore_written")),
          ("operationId", json!(supervised.id())),
        ],
      );
      (
        RestoreSettlement::Finished(RestoreOutcome::Ok {
          pre_restore_path: preserved,
        }),
        lease,
      )
    }
    NativeRestoreOutcome::Failed {
      detail,
      reopen_error,
      worker_state,
      lease,
    } => {
      // The outcome carries the worker's real state: a pre-close failure
      // never closed it, and a settled post-close failure only exists after
      // a successful reopen (a failed reopen is NeedsRecovery).
      supervised.worker_state(worker_state);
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
      (
        RestoreSettlement::Finished(RestoreOutcome::Err(failure)),
        lease,
      )
    }
    NativeRestoreOutcome::NeedsRecovery { detail, lease } => {
      supervised.worker_state(JournalWorkerState::Closed);
      logger.error(
        "Restore needs recovery",
        &[("event", json!("restore_needs_recovery"))],
      );
      (RestoreSettlement::NeedsRecovery { detail }, lease)
    }
  };
  // Mirror terminal stage in memory, record the settlement, persist durably,
  // publish, and only then release the lease and wake waiters.
  supervised.note_local(settlement.stage());
  // The settlement must be stored BEFORE the terminal writer runs:
  // `finish_restore_operation` reads it to derive the ledger stage/detail and
  // only persists when the operation is active and settled.
  supervised.settle_silent(settlement.clone());
  restore_gate().publish_settling();
  // The single terminal writer: returns the EFFECTIVE settlement (an
  // in-memory NeedsRecovery plus the history latch on a write failure).
  let effective = super::operation::finish_restore_operation(&supervised, settlement).await;
  // Publish the terminal phase with the effective settlement, under the
  // same critical section as the decision (NEW-8). Never `Settled` for a
  // value that is not final.
  restore_gate().publish_settled(effective.clone());
  if !matches!(
    effective,
    RestoreSettlement::Finished(RestoreOutcome::Err(_))
  ) {
    shutdown_signal.cancel();
  }
  // Release the backup lease LAST, after durable settlement and publication
  // (R10-C1). `complete` only notifies; `wait()` re-checks the stored value.
  drop(lease);
  supervised.complete();
}

/// Cancellation-safe entry point for `POST /api/backup/restore` (H8, `NF-1`).
///
/// The slot-first registration, durable acceptance and handle store run inside
/// a detached coordinator task, and the reply travels over a `oneshot`
/// channel, so dropping the caller's HTTP future cannot strand
/// `REGISTRY.active` or an orphaned `accepted` ledger row - and a disconnect
/// after the durable acceptance drops only `rx`: the restore task continues.
/// The restore task's handle is registered in the gate's handle slot **before**
/// any destructive work (route discipline, `R10-C1`): the slot is reserved
/// first and the request is refused with 409 (`RestoreStillRunning`) while a
/// previous task is still running, so restores never queue.
///
/// Lock discipline: `handle slot -> GateState`; the handle slot is never locked
/// while `GateState` is held, and `GateState` is never held across an `.await`.
#[allow(clippy::too_many_arguments)]
pub async fn start_native_restore_operation(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  requested_id: Option<String>,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> Result<String, super::operation::BeginRestoreError> {
  let (tx, rx) = tokio::sync::oneshot::channel();
  tokio::spawn(async move {
    let result = register_and_accept_native_restore(
      worker,
      data_dir,
      filename,
      requested_id,
      logger,
      shutdown_signal,
      now,
      ops,
      deadline,
    )
    .await;
    let _ = tx.send(result);
  });
  rx.await.unwrap_or_else(|_| {
    Err(super::operation::BeginRestoreError::HistoryUnavailable {
      detail: "the restore coordinator task stopped before responding".to_string(),
    })
  })
}

/// The slot-first registration itself: reserve the handle slot, run the
/// durable acceptance under it, spawn the one restore task and store its
/// handle with no `.await` between the spawn and the store.
#[allow(clippy::too_many_arguments)]
async fn register_and_accept_native_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  requested_id: Option<String>,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> Result<String, super::operation::BeginRestoreError> {
  // 1. Slot-first registration: reserve the handle slot before anything is
  //    spawned. A live task's handle occupies it: refuse now, spawn nothing.
  let Ok(mut slot) = restore_gate().try_reserve_handle_slot() else {
    return Err(super::operation::BeginRestoreError::RestoreStillRunning);
  };
  // 2. Acceptance (durable) runs on this task; its blocking body is guarded.
  let begun = super::operation::begin_restore_operation_with_candidate(
    data_dir.clone(),
    requested_id,
    Some(filename.clone()),
  )
  .await;
  let operation = match begun {
    Ok(operation) => operation,
    Err(err) => {
      // Nothing was spawned: release the reservation so the next request is
      // not refused by it.
      drop(slot);
      return Err(err);
    }
  };
  let operation_id = operation.id().to_string();
  // 3. Spawn the one restore task, then store its handle with no `.await`
  //    between the spawn and the store (cancel-safe: an abort of this caller
  //    cannot lose the handle).
  let handle = tokio::spawn(native_restore_task(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_signal,
    now,
    ops,
    deadline,
    Arc::clone(&operation),
  ));
  *slot = Some(handle);
  drop(slot);
  Ok(operation_id)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::backup_service::create_backup;
  use crate::features::backup::models::{BackupOutcome, BackupSlot};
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
    ControlLedger::init_new(dir.path()).expect("control ledger");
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
    let outcome = create_backup(
      &worker,
      dir.path(),
      BackupSlot::Daily,
      create_console_logger().as_ref(),
    )
    .await
    .expect("backup");
    // A restore in a parallel test interrupts the process-wide backup gate,
    // and `create_backup` reports that as `Ok(BackupOutcome::Err)`: the slot
    // would silently not exist. The lock prevents it; this assertion makes
    // the failure unmistakable if it ever happens again.
    assert!(
      matches!(outcome, BackupOutcome::Ok { .. }),
      "the fixture backup must be written, got {outcome:?}"
    );
    (dir, worker)
  }

  fn operation_id() -> String {
    uuid::Uuid::new_v4().to_string()
  }

  /// E1: the normal path restores, writes R, keeps the preserved snapshot and
  /// deliberately leaves the worker closed.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn e1_a_normal_restore_commits_the_restored_generation_and_keeps_the_worker_closed() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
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
      ..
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
    let _guard = NATIVE_TEST_LOCK.lock().await;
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
      matches!(
        &outcome,
        NativeRestoreOutcome::Failed {
          worker_state: JournalWorkerState::Reopened,
          ..
        }
      ),
      "the worker was closed and reopened: {outcome:?}"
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
    // F5: the stepped timeout is restored on the exhausted path as well.
    assert_eq!(
      crate::core::db::pragmas::read_pragma(&destination, "busy_timeout"),
      Some(1),
      "the destination keeps its previous busy timeout"
    );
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

  /// F5: the busy-timeout guard restores the previous value on every exit -
  /// an early `?` return included, not only the success path.
  #[test]
  fn f5_the_busy_timeout_guard_restores_on_early_return() {
    use crate::core::db::pragmas::read_pragma;

    let mut conn = Connection::open_in_memory().expect("memory");
    conn
      .busy_timeout(Duration::from_millis(4321))
      .expect("previous timeout");
    let early: rusqlite::Result<()> = (|| {
      let restore = BusyTimeoutRestore::new(&mut conn);
      restore.busy_timeout(Duration::from_millis(7))?;
      assert_eq!(read_pragma(&restore, "busy_timeout"), Some(7));
      // The failure a `?` would return after the timeout was stepped.
      Err(rusqlite::Error::InvalidQuery)
    })();
    assert!(early.is_err());
    assert_eq!(
      read_pragma(&conn, "busy_timeout"),
      Some(4321),
      "the previous timeout is restored after an early return"
    );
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

  /// Removes the live database when `open_maintenance` is called, then fails
  /// to open â€” simulating a missing live file during restore settlement (C3).
  struct DeletingMaintenanceOps;

  impl RestoreFileOps for DeletingMaintenanceOps {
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
      path: &Path,
    ) -> Result<MaintenanceConnection, super::super::file_ops::MaintenanceError> {
      for suffix in ["", "-wal", "-shm"] {
        let p = super::super::types::with_suffix(path, suffix);
        let _ = std::fs::remove_file(p);
      }
      Err(super::super::file_ops::MaintenanceError::NotVerified(
        "injected: live database vanished before maintenance open".to_string(),
      ))
    }
  }

  /// C3: if the live database is missing during settlement, `DbWorker::reopen`
  /// must never create an empty database and the restore must settle as
  /// `NeedsRecovery`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn c3_missing_live_db_never_recreates_on_reopen_and_settles_needs_recovery() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("c3").await;
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      operation_id(),
      create_console_logger(),
      chrono::Utc::now(),
      Arc::new(DeletingMaintenanceOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    assert!(
      matches!(outcome, NativeRestoreOutcome::NeedsRecovery { .. }),
      "expected NeedsRecovery when live DB vanished: {outcome:?}"
    );
    assert!(
      !dir.path().join(DATABASE_FILENAME).exists(),
      "restore settlement must never create an empty rtwiki.sqlite"
    );
    assert!(worker.is_shutdown(), "worker must remain closed");
  }

  /// Serializes unit tests in this module that touch the process-wide
  /// restore/backup gates or the `REGISTRY.active` slot: a restore interrupts
  /// the backup gate, so a parallel test's `fixture()` backup would otherwise
  /// vanish without any REGISTRY collision at all.
  static NATIVE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

  /// H5: `begin_restore_operation` fails closed when the live database is
  /// missing or unreadable instead of substituting `baseline`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn h5_missing_or_unreadable_live_generation_fails_closed() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let dir = TempDir::new("h5");
    ControlLedger::init_new(dir.path()).expect("ledger");
    // Missing live DB -> HistoryUnavailable (never silently accepted as baseline).
    let err = super::super::operation::begin_restore_operation(dir.path().to_path_buf(), None)
      .await
      .expect_err("missing live DB must fail closed");
    assert!(
      matches!(
        err,
        super::super::operation::BeginRestoreError::HistoryUnavailable { .. }
      ),
      "{err:?}"
    );
    // Corrupt live DB -> HistoryUnavailable.
    std::fs::write(dir.path().join(DATABASE_FILENAME), b"not sqlite").expect("corrupt db");
    let err = super::super::operation::begin_restore_operation(dir.path().to_path_buf(), None)
      .await
      .expect_err("corrupt live DB must fail closed");
    assert!(
      matches!(
        err,
        super::super::operation::BeginRestoreError::HistoryUnavailable { .. }
      ),
      "{err:?}"
    );
  }

  /// H6: a valid migrated backup with a mismatched `page_size` (4096 vs 8192)
  /// is refused before closing `DbWorker`, leaving the original database open
  /// and serving.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn h6_mismatched_page_size_is_refused_before_closing_worker() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("h6").await;
    let backups_dir = dir.path().join("backups");
    std::fs::create_dir_all(&backups_dir).expect("backups dir");
    let wrong_page_size = backups_dir.join("rtwiki-backup-weekly");
    {
      let mut conn = Connection::open(&wrong_page_size).expect("backup db");
      let attachments = dir.path().join("attachments-4096");
      std::fs::create_dir_all(&attachments).expect("attachments");
      crate::core::db::migrations::run_migrations(
        &mut conn,
        &attachments,
        create_console_logger().as_ref(),
      )
      .expect("migrations");
      conn
        .execute_batch("PRAGMA journal_mode = DELETE; PRAGMA page_size = 4096; VACUUM;")
        .expect("rebuild with page_size 4096");
      assert_eq!(
        crate::core::db::pragmas::read_pragma(&conn, "page_size"),
        Some(4096)
      );
    }

    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-weekly".to_string(),
      operation_id(),
      create_console_logger(),
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    match outcome {
      NativeRestoreOutcome::Failed {
        detail,
        reopen_error,
        worker_state,

        lease: None,
      } => {
        assert!(
          detail.contains("page size"),
          "expected page-size refusal: {detail}"
        );
        assert!(reopen_error.is_none());
        // F7: the worker was never closed on this path, so the status must
        // say so instead of claiming a reopen.
        assert_eq!(worker_state, JournalWorkerState::Open);
      }
      other => panic!("expected pre-close Failed on page_size mismatch, got {other:?}"),
    }
    assert!(
      !worker.is_shutdown(),
      "worker was never closed and still serves"
    );
    let title: String = worker
      .submit(|conn| {
        Ok(
          conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
            r.get(0)
          })?,
        )
      })
      .await
      .expect("original DB still serving");
    assert_eq!(title, "Kept");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// H8: dropping the outer `start_native_restore_operation` future mid-flight
  /// must not strand `REGISTRY.active` or leave an orphaned `accepted` row.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn h8_dropped_admission_future_does_not_strand_active_slot() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("h8").await;
    let op_id = operation_id();
    let shutdown = CancellationToken::new();
    {
      let mut fut = std::pin::pin!(start_native_restore_operation(
        Arc::clone(&worker),
        dir.path().to_path_buf(),
        "rtwiki-backup-daily".to_string(),
        Some(op_id.clone()),
        create_console_logger(),
        shutdown.clone(),
        chrono::Utc::now(),
        Arc::new(RealRestoreFileOps),
        Duration::from_secs(30),
      ));
      // One poll deterministically spawns the detached coordinator and parks at
      // `rx.await`; dropping `fut` immediately cancels the caller mid-flight.
      let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
      assert!(matches!(
        std::future::Future::poll(fut.as_mut(), &mut cx),
        std::task::Poll::Pending
      ));
    }

    // Wait for the detached coordinator + supervisor to finish settlement and
    // release the active slot. No sleeps: the terminal settlement is published
    // through the gate's `watch` channel (the latest value is retained, so a
    // publish before the subscription is never lost) and the gate's task slot
    // is joined through the public API.
    let mut phase_rx = restore_gate().phase_rx();
    // The watch retains the latest value, so a phase published before this
    // subscription was made is still visible; wait only for the terminal one.
    let settlement = tokio::time::timeout(Duration::from_secs(30), async {
      loop {
        if let super::super::gate::GatePhase::Settled { settlement } = phase_rx.borrow().clone() {
          break settlement;
        }
        phase_rx
          .changed()
          .await
          .expect("the gate phase publisher dropped");
      }
    })
    .await
    .expect("the restore task never published a settled phase");
    assert!(
      matches!(
        settlement,
        RestoreSettlement::Finished(RestoreOutcome::Ok { .. })
      ),
      "the restore settled as {settlement:?}"
    );
    // The detached coordinator task has finished, and the in-memory slot was
    // released, so a second restore is not blocked by the cancelled caller.
    assert!(
      restore_gate()
        .join_restore_task(Duration::from_secs(15))
        .await
        .expect("the handle slot lock is never held across an await"),
      "the detached restore task did not finish"
    );
    assert!(
      super::super::operation::live_restore_status(None).is_none(),
      "the in-memory active slot was not released"
    );
    let record = match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => snapshot
        .find(&op_id)
        .cloned()
        .expect("the operation was recorded"),
      other => panic!("the control ledger is unreadable after the restore: {other:?}"),
    };
    assert_eq!(
      record.stage,
      LedgerStage::Succeeded,
      "the durable terminal record was not written"
    );
    assert!(
      shutdown.is_cancelled(),
      "restore completed and signalled shutdown"
    );
  }

  /// A file made read-only for the test's lifetime and restored on drop, so a
  /// failing assertion never leaves an undeletable temp directory behind.
  struct ReadOnlyFile(PathBuf);

  impl ReadOnlyFile {
    fn set(path: &Path) -> Self {
      let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
      permissions.set_readonly(true);
      std::fs::set_permissions(path, permissions).expect("read-only");
      Self(path.to_path_buf())
    }
  }

  impl Drop for ReadOnlyFile {
    // Clearing the read-only attribute is exactly the point: it is the Windows
    // file attribute this test set, and a test temp directory must stay
    // deletable afterwards.
    #[allow(clippy::permissions_set_readonly_false)]
    fn drop(&mut self) {
      let Ok(metadata) = std::fs::metadata(&self.0) else {
        return;
      };
      let mut permissions = metadata.permissions();
      permissions.set_readonly(false);
      let _ = std::fs::set_permissions(&self.0, permissions);
    }
  }

  /// Opens the real maintenance connection, then blocks the snapshot
  /// destination and makes the live database read-only: the snapshot fails
  /// while the original bytes are intact, and the worker cannot reopen.
  struct FailingSnapshotOps {
    live: PathBuf,
    pre_restore: PathBuf,
    readonly: std::sync::Mutex<Option<ReadOnlyFile>>,
  }

  impl FailingSnapshotOps {
    fn release(&self) {
      let _ = self.readonly.lock().expect("readonly").take();
    }
  }

  impl RestoreFileOps for FailingSnapshotOps {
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
      path: &Path,
    ) -> Result<MaintenanceConnection, super::super::file_ops::MaintenanceError> {
      let connection = MaintenanceConnection::open(path)?;
      // The snapshot writes a NEW file: a directory at its planned name makes
      // it fail after the maintenance connection is already open.
      std::fs::create_dir_all(&self.pre_restore).expect("the snapshot destination is blocked");
      *self.readonly.lock().expect("readonly") = Some(ReadOnlyFile::set(&self.live));
      Ok(connection)
    }
  }

  /// A snapshot failure is not a replacement attempt: the snapshot only reads
  /// the live database, so an intact original must settle as an untouched
  /// original that startup accepts and serves - never as an operation that
  /// demands a recovery artifact which was never recorded.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn a_snapshot_failure_with_an_intact_original_settles_and_startup_serves() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("snapshot-fail").await;
    let data_dir = dir.path().to_path_buf();
    let live = data_dir.join(DATABASE_FILENAME);
    let now = chrono::Utc::now();
    let pre_restore = unique_pre_restore_path(&data_dir, now);
    let ops = Arc::new(FailingSnapshotOps {
      live: live.clone(),
      pre_restore,
      readonly: std::sync::Mutex::new(None),
    });
    let op_id = operation_id();
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      data_dir.clone(),
      "rtwiki-backup-daily".to_string(),
      op_id.clone(),
      create_console_logger(),
      now,
      ops.clone(),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    assert!(
      matches!(outcome, NativeRestoreOutcome::NeedsRecovery { .. }),
      "the reopen is blocked, so the not-yet-replaced original is unresolved: {outcome:?}"
    );
    ops.release();

    // The durable record never claimed a replacement: the snapshot's failure
    // stayed pre-destructive and no preserved identity was recorded.
    let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
    let operation = ledger.find(&op_id).expect("read").expect("present");
    assert_eq!(operation.stage, LedgerStage::NeedsRecovery);
    assert_eq!(
      operation.phase,
      super::super::ExecutionPhase::Staged,
      "taking a snapshot is not a destructive step"
    );
    assert_eq!(operation.preserved_filename, None);

    // Startup proves the intact original and settles it as unsuccessful.
    let decision = super::super::reconcile_startup(&data_dir);
    assert_eq!(
      decision,
      super::super::StartupDecision::RecordUnsuccessful {
        operation_id: op_id.clone()
      },
      "an intact original settles instead of demanding recovery"
    );
    super::super::apply_startup_decision(&data_dir, &decision).expect("apply");
    assert_eq!(
      super::super::reconcile_startup(&data_dir),
      super::super::StartupDecision::Proceed {
        restore_disabled: None
      }
    );

    // It serves again, with the original content intact.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("the original reopens");
    let title: String = worker
      .submit(|conn| {
        Ok(
          conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |row| {
            row.get(0)
          })?,
        )
      })
      .await
      .expect("the original serves");
    assert_eq!(title, "Kept");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// `O` is read through the `DbWorker` (`R10-C2`, §9.2 Group A): the original
  /// generation comes from `worker.submit(...)`, never a raw second connection.
  /// A stored generation is returned verbatim; a database with no generation
  /// row is the baseline.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn the_original_generation_o_is_read_through_the_worker() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("gen-o").await;
    // No generation row yet: the strict read is the baseline.
    assert_eq!(
      read_original_generation(&worker)
        .await
        .expect("baseline read"),
      GENERATION_BASELINE
    );
    // A stored generation is read back through the worker verbatim.
    let generation = new_generation();
    let to_write = generation.clone();
    worker
      .submit(move |conn| {
        crate::features::settings::repo::write_generation_core(conn, &to_write).map_err(|err| {
          crate::core::error::CoreError::Config(format!("the generation write failed: {err}"))
        })
      })
      .await
      .expect("the generation write succeeds");
    assert_eq!(
      read_original_generation(&worker)
        .await
        .expect("stored read"),
      generation
    );
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    let _ = std::fs::remove_dir_all(dir.path());
  }

  /// G4 settlement ordering (`R10-C2`): a failed restore records its terminal
  /// `Failed` ledger entry durably, and only then may the privately reopened
  /// worker resume serving. The outcome proves the order: the durable record
  /// exists and the worker serves with the original content.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn the_failed_settlement_is_durable_before_the_worker_resumes_serving() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("g4-order").await;
    let data_dir = dir.path().to_path_buf();
    let op_id = operation_id();
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      data_dir.clone(),
      "rtwiki-backup-daily".to_string(),
      op_id.clone(),
      create_console_logger(),
      chrono::Utc::now(),
      Arc::new(RefusingMaintenanceOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    assert!(
      matches!(
        &outcome,
        NativeRestoreOutcome::Failed {
          worker_state: JournalWorkerState::Reopened,
          ..
        }
      ),
      "the failure path must fence-reopen: {outcome:?}"
    );
    // The durable record: terminal `Failed` for exactly this operation.
    let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
    let record = ledger
      .find(&op_id)
      .expect("the accepted record exists")
      .expect("the record is present");
    assert_eq!(record.stage, LedgerStage::Failed);
    // The fence was lifted only after that durable write: the worker serves.
    assert!(!worker.is_shutdown());
    let title: String = worker
      .submit(|conn| {
        Ok(
          conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
            r.get(0)
          })?,
        )
      })
      .await
      .expect("the worker serves after the durable Failed record");
    assert_eq!(title, "Kept");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// The panic window after a persisted terminal record (`R10-C2`): once the
  /// terminal record is durable, the owner reads it back and never attempts a
  /// second write. A second terminal write is a no-op that changes nothing -
  /// no overwrite, no write-failure latch - so a panic between the durable
  /// write and the read-back can never corrupt the ledger history.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_second_terminal_write_never_overwrites_the_persisted_record() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("panic-window").await;
    let data_dir = dir.path().to_path_buf();
    let op_id = operation_id();
    let outcome = perform_native_restore_with(
      Arc::clone(&worker),
      data_dir.clone(),
      "rtwiki-backup-daily".to_string(),
      op_id.clone(),
      create_console_logger(),
      chrono::Utc::now(),
      Arc::new(RefusingMaintenanceOps),
      Duration::from_secs(30),
      Duration::from_millis(500),
    )
    .await;
    assert!(matches!(outcome, NativeRestoreOutcome::Failed { .. }));

    let ledger = ControlLedger::open_existing(&data_dir).expect("ledger");
    let before = ledger
      .find(&op_id)
      .expect("present")
      .expect("present")
      .clone();
    assert_eq!(before.stage, LedgerStage::Failed);

    // The simulated panic-window retry: a second terminal write for the same
    // operation must never overwrite the persisted record. An idempotent
    // repeat of the exact same stage is a no-op (`Ok(false)`); a conflicting
    // stage fails closed. Either way the durable record is unchanged and no
    // write-failure latch is applied.
    let same = ledger
      .record_terminal(
        &op_id,
        LedgerStage::Failed,
        Some("an idempotent repeat of the same terminal stage"),
        &now_text(),
      )
      .expect("the same-stage repeat is allowed and inert");
    assert!(
      !same,
      "a terminal record is never overwritten by a second write"
    );
    let conflicting = ledger.record_terminal(
      &op_id,
      LedgerStage::Succeeded,
      Some("a conflicting stage the owner must never write"),
      &now_text(),
    );
    assert!(
      conflicting.is_err(),
      "a conflicting terminal stage fails closed: {conflicting:?}"
    );
    let after = ledger.find(&op_id).expect("present").expect("present");
    assert_eq!(after.stage, before.stage);
    assert_eq!(after.detail, before.detail);
    assert_eq!(after.updated_at, before.updated_at);
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }
}
