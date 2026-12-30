use super::super::candidate::resolve_backup_candidate;
use super::super::file_ops::RestoreFileOps;
use super::super::gate::restore_gate;
use super::super::generation::prepare_staged_candidate;
use super::super::ledger::{ControlLedger, LedgerStage, RestoreOperationRecord};
use super::super::operation::{JournalWorkerState, RestoreOperation, RestoreStage};
use super::super::staging::{stage_backup, StageFailure, StagedCandidate};
use super::super::types::is_valid_pre_restore_filename;
use super::maintenance::{resolve_maintenance_outcome, run_maintenance, MaintenanceInputs};
use super::{leased_step, now_text, NativeRestoreOutcome};
use crate::core::config::DATABASE_FILENAME;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use crate::features::backup::BackupGuard;
#[cfg(test)]
use crate::features::settings::repo::{read_generation_strict, GENERATION_BASELINE};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

#[cfg(test)]
struct BeforeCloseBarrier {
  reached: tokio::sync::oneshot::Sender<()>,
  proceed: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
static BEFORE_CLOSE_BARRIER: std::sync::OnceLock<std::sync::Mutex<Option<BeforeCloseBarrier>>> =
  std::sync::OnceLock::new();

#[cfg(test)]
pub(super) fn install_before_close_barrier() -> (
  tokio::sync::oneshot::Receiver<()>,
  tokio::sync::oneshot::Sender<()>,
) {
  let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
  let (proceed_tx, proceed_rx) = tokio::sync::oneshot::channel();
  let slot = BEFORE_CLOSE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  *slot.lock().expect("before-close barrier lock") = Some(BeforeCloseBarrier {
    reached: reached_tx,
    proceed: proceed_rx,
  });
  (reached_rx, proceed_tx)
}

#[cfg(test)]
async fn await_before_close_barrier() {
  let barrier = BEFORE_CLOSE_BARRIER
    .get_or_init(|| std::sync::Mutex::new(None))
    .lock()
    .expect("before-close barrier lock")
    .take();
  if let Some(barrier) = barrier {
    let _ = barrier.reached.send(());
    let _ = barrier.proceed.await;
  }
}

/// The native pipeline (Â§8 steps 8-16): returns an outcome only. Never
/// acquires admission or the backup lease, never re-reads `O`, never writes
/// `accepted` or any terminal row, and never publishes settlement (`NR1`).
#[allow(clippy::too_many_arguments)]
pub(super) async fn perform_native_restore_pipeline(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  record: RestoreOperationRecord,
  lease: BackupGuard,
  logger: SharedLogger,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  retry_budget: Duration,
  operation: Option<Arc<RestoreOperation>>,
) -> NativeRestoreOutcome {
  let operation_id = record.operation_id.clone();
  let original = record.original_generation.clone();
  let restored = record.restored_generation.clone();
  let filename = record.candidate_filename.clone().unwrap_or_default();
  // Every post-acceptance blocking step owns the backup lease and a pre-spawn
  // blocking guard inside its blocking closure (`leased_step`), so aborting
  // the async task can never release the lease or let `wait_blocking_idle()`
  // observe zero while staging, validation, the worker close/checkpoint or
  // terminal persistence is still running (G2, H-A1).
  let mut lease = Some(lease);
  let Some(planned_name) = record.planned_preserved_filename.as_deref() else {
    return fail_before_close(
      "the restore operation has no planned preservation filename".to_string(),
      lease,
    );
  };
  if !is_valid_pre_restore_filename(planned_name) {
    return fail_before_close(
      format!("the planned preservation filename '{planned_name}' is invalid"),
      lease,
    );
  }
  let preserved = data_dir.join(planned_name);
  let ledger_dir = data_dir.clone();
  let ledger = match leased_step(&mut lease, move || {
    ControlLedger::open_existing(&ledger_dir)
  })
  .await
  {
    Ok(Ok(ledger)) => ledger,
    Ok(Err(detail)) => {
      return fail_before_close(format!("restore is disabled: {detail}"), lease);
    }
    Err(detail) => return NativeRestoreOutcome::NeedsRecovery { detail, lease },
  };

  // 8. Stage the candidate privately and validate the exact bytes (including
  //    recorded SHA-256 and WAL page-size compatibility before closing DbWorker).
  //    `Arc` keeps the staged file alive until the LAST blocking reader exits,
  //    even if the async restore task is cancelled (`R10-C1`).
  //    SHA-256 verification and `page_size` read run inside `validate_staged`
  //    while `InspectConnection` holds Windows `FILE_SHARE_READ`, eliminating
  //    a redundant staged open while keeping full cryptographic verification.
  //    (No continuous write exclusion is claimed after that handle drops.)
  let staged = match stage_candidate(&mut lease, data_dir.clone(), filename, logger.clone()).await {
    Ok(staged) => Arc::new(staged),
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  };
  let staged_page_size = match validate_staged(&mut lease, &staged, logger.clone()).await {
    Ok(page_size) => page_size,
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  };
  match verify_page_size_compatibility(&worker, staged_page_size).await {
    Ok(()) => {}
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  }

  // 9. Migrate historical candidates to the latest schema, write restore
  //    generation `R`, and verify the latest schema + integrity + FKs on the
  //    private staged copy before closing `DbWorker` or touching the live DB.
  let staged_for_write = Arc::clone(&staged);
  let restored_for_write = restored.clone();
  let logger_for_write = logger.clone();
  match leased_step(&mut lease, move || {
    prepare_staged_candidate(
      staged_for_write.path(),
      &restored_for_write,
      logger_for_write.as_ref(),
    )
  })
  .await
  {
    Ok(Ok(())) => {}
    Ok(Err(detail)) => return fail_before_close(detail, lease),
    Err(detail) => return NativeRestoreOutcome::NeedsRecovery { detail, lease },
  }
  let stage_ledger = ledger.clone();
  let stage_id = operation_id.clone();
  let stage_now = now_text();
  match leased_step(&mut lease, move || {
    stage_ledger
      .update_stage(&stage_id, LedgerStage::Staged, None, &stage_now)
      .map_err(|err| err.0)
  })
  .await
  {
    Ok(Ok(_)) => {}
    Ok(Err(err)) => return fail_before_close(err, lease),
    Err(detail) => return NativeRestoreOutcome::NeedsRecovery { detail, lease },
  }

  // 11. Close and drain the worker via `close_holding` (`M1`): moves both the
  // blocking guard and backup lease directly into `DbWorker`'s single blocking
  // join closure (no nested `spawn_blocking` + `Handle::block_on`).
  if let Some(op) = &operation {
    op.note_local(RestoreStage::ClosingDatabase);
  }
  #[cfg(test)]
  await_before_close_barrier().await;
  let close_end = Instant::now() + deadline;
  let close_budget = remaining_until(close_end);
  let blocking = restore_gate().begin_blocking();
  let held = lease.take();
  let (close, returned) = worker.close_holding(close_budget, (blocking, held)).await;
  if let Some((_blocking, held)) = returned {
    lease = held;
  }
  if !close.closed {
    let detail = close
      .full_save
      .detail
      .unwrap_or_else(|| "the database worker did not close".to_string());
    // `A-F2`: never verify the original database or reopen privately while the
    // previous worker has not confirmed closure. Return `NeedsRecovery` so
    // `settle_native_outcome` (`R1`) fences admission, verifies closure, and
    // retains ownership for retry if closure remains unconfirmed.
    return NativeRestoreOutcome::NeedsRecovery { detail, lease };
  }

  if let Some(op) = &operation {
    op.note_local(RestoreStage::PreservingLiveDatabase);
  }
  // 12-18. The maintenance phase on a blocking thread: the staged-candidate
  // cleanup owner travels INTO the blocking closure while `leased_step` owns
  // the backup lease and blocking guard, so cancelling the async task cannot
  // release either while maintenance still reads/writes (`R10-C1`, `H-A1`).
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
    staged_owner: staged,
    operation_id: operation_id.clone(),
    original: original.clone(),
    restored: restored.clone(),
    ledger: ledger.clone(),
    logger: logger.clone(),
    ops,
    retry_budget,
    now: now_text(),
  };
  let phase = match leased_step(&mut lease, move || run_maintenance(inputs)).await {
    Ok(phase) => phase,
    Err(detail) => return NativeRestoreOutcome::NeedsRecovery { detail, lease },
  };

  let live = data_dir.join(DATABASE_FILENAME);
  resolve_maintenance_outcome(
    phase, &worker, lease, &live, &preserved, &original, &restored, &logger, deadline,
  )
  .await
}

/// Distinguishes an expected pre-close refusal (backup lease still held) from
/// abnormal blocking-task completion (panic/abort where the lease was dropped,
/// requiring `NeedsRecovery` rather than an ordinary `Failed` outcome, `G-A1`).
enum StepFailure {
  Refused(String),
  Abnormal(String),
}

/// SQLite Online Backup API (`sqlite3_backup_step`) fails with
/// `SQLITE_READONLY` if the destination is in WAL mode and its `page_size`
/// differs from the source. Check compatibility before closing `DbWorker`.
async fn verify_page_size_compatibility(
  worker: &DbWorker,
  staged_page_size: i64,
) -> Result<(), StepFailure> {
  let live_page_size = worker
    .submit(|conn| Ok(crate::core::db::pragmas::read_pragma(conn, "page_size")))
    .await
    .map_err(|err| {
      StepFailure::Refused(format!("the live database page size cannot be read: {err}"))
    })?
    .ok_or_else(|| StepFailure::Refused("the live database reported no page_size".to_string()))?;
  if live_page_size != staged_page_size {
    return Err(StepFailure::Refused(format!(
      "the backup page size ({staged_page_size}) does not match the live database page size ({live_page_size}); SQLite Online Backup requires matching page sizes in WAL mode"
    )));
  }
  Ok(())
}

/// Pre-close failure: nothing destructive ran, the worker is still serving,
/// and the backup lease is returned to the restore task inside the outcome so
/// it is held through durable terminal settlement (`R10-C1`).
fn fail_before_close(detail: String, lease: Option<BackupGuard>) -> NativeRestoreOutcome {
  NativeRestoreOutcome::Failed {
    detail,
    reopen_error: None,
    worker_state: JournalWorkerState::Open,
    lease,
  }
}

#[cfg(test)]
pub(super) async fn read_original_generation(worker: &DbWorker) -> Result<String, String> {
  match worker.submit(|conn| Ok(read_generation_strict(conn))).await {
    Ok(Ok(Some(generation))) => Ok(generation),
    Ok(Ok(None)) => Ok(GENERATION_BASELINE.to_string()),
    Ok(Err(detail)) => Err(detail),
    Err(err) => Err(format!("the restore generation cannot be read: {err}")),
  }
}

async fn stage_candidate(
  lease: &mut Option<BackupGuard>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
) -> Result<StagedCandidate, StepFailure> {
  let source = resolve_backup_candidate(&data_dir, &filename).map_err(|outside| {
    StepFailure::Refused(format!(
      "the backup name '{outside}' is not inside backups/"
    ))
  })?;
  match leased_step(lease, move || stage_backup(&data_dir, &source)).await {
    Ok(Ok(staged)) => Ok(staged),
    Ok(Err(StageFailure::PathOutside)) => Err(StepFailure::Refused(
      "the backup resolves outside backups/".to_string(),
    )),
    Ok(Err(StageFailure::Missing)) => {
      logger.warn(
        "Backup file refused",
        &[
          ("event", json!("backup_validate")),
          ("reason", json!("not-a-file")),
        ],
      );
      Err(StepFailure::Refused(
        "the backup file does not exist".to_string(),
      ))
    }
    Ok(Err(StageFailure::Io(detail))) => Err(StepFailure::Refused(format!(
      "the backup could not be staged: {detail}"
    ))),
    Err(join) => Err(StepFailure::Abnormal(join)),
  }
}

async fn validate_staged(
  lease: &mut Option<BackupGuard>,
  staged: &Arc<StagedCandidate>,
  logger: SharedLogger,
) -> Result<i64, StepFailure> {
  // Keep the staged candidate alive until the validator (blocking body) exits.
  let keepalive = Arc::clone(staged);
  let path = staged.path().to_path_buf();
  let expected_size = staged.byte_size();
  let expected_sha256 = staged.sha256().to_string();
  match leased_step(lease, move || {
    let _staged_owner = keepalive;
    crate::features::backup::validation::validate_staged_backup_file(
      &path,
      expected_size,
      &expected_sha256,
      logger.as_ref(),
    )
  })
  .await
  {
    Ok(Ok(page_size)) => Ok(page_size),
    Ok(Err(detail)) => Err(StepFailure::Refused(detail)),
    Err(join) => Err(StepFailure::Abnormal(join)),
  }
}
