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
//! registers one gate-owned restore task from `routes.rs`. That task runs
//! admission, backup lease, durable acceptance and this pipeline (steps 8-16)
//! inline, then performs the single terminal write and settlement (steps 17-19).
//! Legacy filesystem-swap code in `perform.rs` remains only for legacy
//! integration tests until Activation Cleanup.

use super::super::backup_gate;
use super::candidate::resolve_backup_candidate;
use super::file_ops::{file_size_and_sha256, RestoreFileOps};
use super::gate::{restore_gate, RestoreAdmission};
use super::generation::{read_generation_file, write_generation_into_candidate, GenerationState};
use super::ledger::{ControlLedger, LedgerStage, RestoreOperationRecord};
#[cfg(test)]
use super::operation::{accept_restore_operation, install_terminal_write_hook};
use super::operation::{
  accept_restore_operation_with_lease, finish_restore_operation_with_lease,
  reconcile_interrupted_restore, BeginRestoreError, JournalWorkerState, RestoreOperation,
  RestoreSettlement, RestoreStage,
};
use super::staging::{stage_backup, StageFailure, StagedCandidate};
use super::types::{
  unique_pre_restore_path, RestoreFailure, RestoreOutcome, RESTORE_FENCED_CLOSE_DEADLINE,
};
use super::verify::prove_database;
#[cfg(test)]
use crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS;
use crate::core::config::{
  DATABASE_FILENAME, RESTORE_BACKUP_PAGES_PER_STEP, RESTORE_BACKUP_RETRY_DELAY_MS,
};
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use crate::features::backup::BackupGuard;
#[cfg(test)]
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
    lease: Option<BackupGuard>,
  },
  /// The restore did not happen and the database is serving again (the
  /// worker was reopened after the original was verified), or it was never
  /// closed in the first place.
  Failed {
    detail: String,
    reopen_error: Option<String>,
    /// The worker's real state after the failure: untouched and serving
    /// (`Open`), closed and successfully reopened (`Reopened`), or `Closed`
    /// when durable `Failed` succeeded but `enable_serving()` failed (`M-A1`).
    worker_state: JournalWorkerState,
    /// The backup lease, held continuously since step 4 and dropped last.
    lease: Option<BackupGuard>,
  },
  /// The database could not be proven to be either side of the restore. It
  /// stays closed and the recorded artifacts are preserved.
  NeedsRecovery {
    detail: String,
    /// The backup lease, held continuously since step 4 and dropped last.
    lease: Option<BackupGuard>,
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

/// Runs one post-acceptance blocking step while the backup lease and a
/// pre-spawn blocking-activity guard are owned by the blocking closure itself.
/// The lease is returned to `lease` only after the closure exits, so aborting
/// or panicking the async restore task cannot release the backup gate or let
/// `wait_blocking_idle()` observe `0` while staging, validation, the worker
/// close/checkpoint or terminal persistence is still running (G2, H-A1).
/// A blocking-task panic drops the lease during unwind, leaving `None` so the
/// caller settles as `NeedsRecovery` with no lease.
async fn leased_step<T, F>(lease: &mut Option<BackupGuard>, work: F) -> Result<T, String>
where
  T: Send + 'static,
  F: FnOnce() -> T + Send + 'static,
{
  let held = lease
    .take()
    .expect("the backup lease is held until terminal settlement");
  let _blocking = restore_gate().begin_blocking();
  match tokio::task::spawn_blocking(move || {
    let _blocking = _blocking;
    let value = work();
    (value, held)
  })
  .await
  {
    Ok((value, held)) => {
      *lease = Some(held);
      Ok(value)
    }
    Err(join) => Err(format!(
      "the restore blocking task ended abnormally: {join}"
    )),
  }
}

/// Test-only pipeline wrapper: runs lease -> acceptance -> pipeline ->
/// single terminal write -> promotion/close without touching the process-wide
/// gate's admission state. Production reaches the pipeline only from
/// `native_restore_task` (NR18).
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
  let operation = RestoreOperation::with_id(data_dir.clone(), operation_id);
  let lease_deadline = Instant::now() + deadline;
  if !backup_gate()
    .wait_owners_idle(remaining_until(lease_deadline))
    .await
  {
    return NativeRestoreOutcome::Failed {
      detail: super::types::BACKUP_GATE_TIMEOUT_DETAIL.to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,
      lease: None,
    };
  }
  let Some(lease) = backup_gate()
    .lock_after_interrupt(remaining_until(lease_deadline))
    .await
  else {
    return NativeRestoreOutcome::Failed {
      detail: super::types::BACKUP_GATE_TIMEOUT_DETAIL.to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,
      lease: None,
    };
  };
  if !backup_gate()
    .wait_vacuum_idle(remaining_until(lease_deadline))
    .await
  {
    return NativeRestoreOutcome::Failed {
      detail: super::types::VACUUM_WAIT_TIMEOUT_DETAIL.to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,
      lease: None,
    };
  }
  let mut lease = Some(lease);
  let record = match accept_restore_operation_with_lease(
    restore_gate(),
    &worker,
    data_dir.clone(),
    &operation,
    Some(filename),
    &mut lease,
  )
  .await
  {
    Ok(record) => record,
    Err(err) => {
      return NativeRestoreOutcome::Failed {
        detail: format!("restore acceptance was refused: {err:?}"),
        reopen_error: None,
        worker_state: JournalWorkerState::Open,
        lease: None,
      };
    }
  };
  let preserved = unique_pre_restore_path(&data_dir, now);
  let outcome = perform_native_restore_pipeline(
    Arc::clone(&worker),
    data_dir,
    record,
    preserved,
    lease.expect("backup lease held through acceptance"),
    logger,
    ops,
    deadline,
    retry_budget,
    Some(Arc::clone(&operation)),
  )
  .await;
  let (effective, lease, test_view, _settled) =
    settle_native_outcome(&worker, &operation, outcome, deadline).await;
  drop(lease);
  operation.complete(effective);
  test_view
}

#[cfg(test)]
struct BeforeCloseBarrier {
  reached: tokio::sync::oneshot::Sender<()>,
  proceed: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
static BEFORE_CLOSE_BARRIER: std::sync::OnceLock<std::sync::Mutex<Option<BeforeCloseBarrier>>> =
  std::sync::OnceLock::new();

#[cfg(test)]
fn install_before_close_barrier() -> (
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

/// The native pipeline (§8 steps 8-16): returns an outcome only. Never
/// acquires admission or the backup lease, never re-reads `O`, never writes
/// `accepted` or any terminal row, and never publishes settlement (`NR1`).
#[allow(clippy::too_many_arguments)]
async fn perform_native_restore_pipeline(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  record: RestoreOperationRecord,
  preserved: PathBuf,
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
  let staged = match stage_candidate(&mut lease, data_dir.clone(), filename, logger.clone()).await {
    Ok(staged) => Arc::new(staged),
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  };
  let byte_size = staged.byte_size();
  let expected_sha256 = staged.sha256().to_string();
  let candidate = match validate_staged(&mut lease, &staged, logger.clone()).await {
    Ok(candidate) => candidate,
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  };
  let staged_for_hash = Arc::clone(&staged);
  let (actual_size, actual_sha256) = match leased_step(&mut lease, move || {
    file_size_and_sha256(staged_for_hash.path())
  })
  .await
  {
    Ok(Ok(identity)) => identity,
    Ok(Err(err)) => {
      return fail_before_close(
        format!("the staged backup identity cannot be read: {err}"),
        lease,
      )
    }
    Err(detail) => return NativeRestoreOutcome::NeedsRecovery { detail, lease },
  };
  if candidate.byte_size != byte_size
    || actual_size != byte_size
    || actual_sha256 != expected_sha256
  {
    return fail_before_close(
      "the staged backup changed after it was validated".to_string(),
      lease,
    );
  }
  match verify_page_size_compatibility(&mut lease, &worker, Arc::clone(&staged)).await {
    Ok(()) => {}
    Err(StepFailure::Refused(detail)) => return fail_before_close(detail, lease),
    Err(StepFailure::Abnormal(detail)) => {
      return NativeRestoreOutcome::NeedsRecovery { detail, lease };
    }
  }

  // 9. R commits with the copy: write it into the private candidate first.
  let staged_for_write = Arc::clone(&staged);
  let restored_for_write = restored.clone();
  match leased_step(&mut lease, move || {
    write_generation_into_candidate(staged_for_write.path(), &restored_for_write)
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
  lease: &mut Option<BackupGuard>,
  worker: &DbWorker,
  staged: Arc<StagedCandidate>,
) -> Result<(), StepFailure> {
  let live_page_size = worker
    .submit(|conn| Ok(crate::core::db::pragmas::read_pragma(conn, "page_size")))
    .await
    .map_err(|err| {
      StepFailure::Refused(format!("the live database page size cannot be read: {err}"))
    })?
    .ok_or_else(|| StepFailure::Refused("the live database reported no page_size".to_string()))?;
  let staged_page_size = match leased_step(lease, move || {
    let conn = Connection::open_with_flags(staged.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
      .map_err(|err| format!("the staged backup cannot be opened to read page_size: {err}"))?;
    crate::core::db::pragmas::read_pragma(&conn, "page_size")
      .ok_or_else(|| "the staged backup reported no page_size".to_string())
  })
  .await
  {
    Ok(Ok(size)) => size,
    Ok(Err(detail)) => return Err(StepFailure::Refused(detail)),
    Err(join) => return Err(StepFailure::Abnormal(join)),
  };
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
async fn read_original_generation(worker: &DbWorker) -> Result<String, String> {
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
) -> Result<crate::features::backup::models::BackupCandidate, StepFailure> {
  // Keep the staged candidate alive until the validator (blocking body) exits.
  let keepalive = Arc::clone(staged);
  let path = staged.path().to_path_buf();
  match leased_step(lease, move || {
    let _staged_owner = keepalive;
    crate::features::backup::validation::validate_backup_file(&path, logger.as_ref())
  })
  .await
  {
    Ok(crate::features::backup::models::ValidationOutcome::Ok(candidate)) => Ok(candidate),
    Ok(crate::features::backup::models::ValidationOutcome::Err(reason)) => Err(
      StepFailure::Refused(format!("the backup did not pass validation ({reason:?})")),
    ),
    Err(join) => Err(StepFailure::Abnormal(join)),
  }
}

// ---------------------------------------------------------------------------
// The maintenance phase (blocking)
// ---------------------------------------------------------------------------

struct MaintenanceInputs {
  live: PathBuf,
  pre_restore: PathBuf,
  staged: PathBuf,
  /// Cleanup owner for the staged file: dropped on the blocking thread after
  /// the maintenance connection closes and the last reader exits (`R10-C1`).
  staged_owner: Arc<StagedCandidate>,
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
    staged_owner,
    operation_id,
    original,
    restored,
    ledger,
    logger,
    ops,
    retry_budget,
    now,
  } = inputs;
  let _staged_owner = staged_owner;

  let mut maintenance = match ops.open_maintenance(&live) {
    Ok(connection) => connection,
    Err(err) => {
      return MaintenanceOutcome::Refused {
        detail: format!("the restore maintenance connection could not be opened: {err}"),
      };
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

  let final_outcome = match outcome {
    // 18. Close the maintenance connection on EVERY path before `_staged_owner`
    //     drops at function exit.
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
  };
  final_outcome
}

/// Proves the original database (if not already proven) and reopens `DbWorker`
/// privately/fenced (`OpenExisting`, zero application submits). Both blocking
/// operations run inside `leased_step` so the backup lease and blocking guard
/// cannot drop early on async abort (`H-A1`). Returns an outcome only: the
/// worker stays `FencedOpen` until `settle_native_outcome` persists the
/// terminal `Failed` row and then calls `enable_serving()`.
#[allow(clippy::too_many_arguments)]
async fn prepare_failed_reopen(
  detail: String,
  already_proven: bool,
  worker: &Arc<DbWorker>,
  mut lease: Option<BackupGuard>,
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
    if lease.is_some() {
      leased_step(&mut lease, move || {
        prove_original(&live, &original, logger.as_ref())
      })
      .await
      .unwrap_or(false)
    } else {
      let _blocking = restore_gate().begin_blocking();
      tokio::task::spawn_blocking(move || {
        let _blocking = _blocking;
        prove_original(&live, &original, logger.as_ref())
      })
      .await
      .unwrap_or(false)
    }
  };
  if !proven {
    return NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
      ),
      lease,
    };
  }
  // Move both blocking guard and backup lease directly into `DbWorker`'s
  // single blocking reopen closure (`M1`, no nested `Handle::block_on`).
  let blocking = restore_gate().begin_blocking();
  let held = lease.take();
  let (reopen_result, returned) = worker
    .reopen_fenced_holding(deadline, (blocking, held))
    .await;
  if let Some((_blocking, held)) = returned {
    lease = held;
  }
  if let Err(reopen_err) = reopen_result {
    return NativeRestoreOutcome::NeedsRecovery {
      detail: format!(
        "{detail} Reopening the database worker failed ({reopen_err}); RTWiki keeps the database closed; restart it to recover."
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

/// Maps the maintenance phase to an outcome only. No terminal ledger write
/// and no worker promotion happen here; `settle_native_outcome` is the single
/// place that writes the terminal record before enabling serving (`G4`).
#[allow(clippy::too_many_arguments)]
async fn resolve_maintenance_outcome(
  phase: MaintenanceOutcome,
  worker: &Arc<DbWorker>,
  lease: Option<BackupGuard>,
  live: &Path,
  preserved: &Path,
  original: &str,
  restored: &str,
  logger: &SharedLogger,
  deadline: Duration,
) -> NativeRestoreOutcome {
  match phase {
    MaintenanceOutcome::Committed { checkpoint_warning } => NativeRestoreOutcome::Restored {
      preserved: preserved.to_path_buf(),
      generation: restored.to_string(),
      checkpoint_warning,
      lease,
    },
    MaintenanceOutcome::Refused { detail }
    | MaintenanceOutcome::SnapshotFailed { detail }
    | MaintenanceOutcome::PreservationUnrecorded { detail } => {
      prepare_failed_reopen(
        detail, false, worker, lease, live, original, logger, deadline,
      )
      .await
    }
    MaintenanceOutcome::CopyRefused {
      detail,
      original_proven,
    } => {
      if original_proven {
        prepare_failed_reopen(
          detail, true, worker, lease, live, original, logger, deadline,
        )
        .await
      } else {
        NativeRestoreOutcome::NeedsRecovery {
          detail: format!(
            "{detail} The original database could not be proven intact; the recovery copies were preserved. Restart RTWiki to recover."
          ),
          lease,
        }
      }
    }
    MaintenanceOutcome::VerifyFailed { detail } | MaintenanceOutcome::CloseFailed { detail } => {
      NativeRestoreOutcome::NeedsRecovery {
        detail: format!("{detail} RTWiki keeps the database closed; restart it to recover."),
        lease,
      }
    }
  }
}

/// Steps 17-19 settlement for an outcome from the pipeline: calls the single
/// terminal writer `finish_restore_operation`, promotes a `FencedOpen` worker
/// ONLY after durable `Failed` persistence (or closes it from `FencedOpen`
/// without promoting on write failure), fences and closes the worker on every
/// `NeedsRecovery` path (`R1`), and returns `(effective, lease, test_view, settled)`.
/// When `settled` is `false` (closure unconfirmed), the caller MUST retain
/// gate ownership via `mark_reconcile_pending` instead of publishing.
async fn settle_native_outcome(
  worker: &Arc<DbWorker>,
  operation: &Arc<RestoreOperation>,
  outcome: NativeRestoreOutcome,
  deadline: Duration,
) -> (
  RestoreSettlement,
  Option<BackupGuard>,
  NativeRestoreOutcome,
  bool,
) {
  let (decided, mut worker_state, mut lease, mut test_view) = match outcome {
    NativeRestoreOutcome::Restored {
      preserved,
      generation,
      checkpoint_warning,
      lease,
    } => {
      let _ = operation.pre_restore(&preserved);
      (
        RestoreSettlement::Finished(RestoreOutcome::Ok {
          pre_restore_path: preserved.clone(),
          checkpoint_warning: checkpoint_warning.clone(),
        }),
        JournalWorkerState::Closed,
        lease,
        NativeRestoreOutcome::Restored {
          preserved,
          generation,
          checkpoint_warning,
          lease: None,
        },
      )
    }
    NativeRestoreOutcome::Failed {
      detail,
      reopen_error,
      worker_state,
      lease,
    } => (
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
        detail: detail.clone(),
        reopen_error: reopen_error.clone(),
      })),
      worker_state,
      lease,
      NativeRestoreOutcome::Failed {
        detail,
        reopen_error,
        worker_state,
        lease: None,
      },
    ),
    NativeRestoreOutcome::NeedsRecovery { detail, lease } => (
      RestoreSettlement::NeedsRecovery {
        detail: detail.clone(),
      },
      JournalWorkerState::Closed,
      lease,
      NativeRestoreOutcome::NeedsRecovery {
        detail,
        lease: None,
      },
    ),
  };

  // Move the backup lease into terminal persistence's blocking closure (`C2`).
  let had_lease = lease.is_some();
  let effective =
    finish_restore_operation_with_lease(restore_gate(), operation, decided.clone(), &mut lease)
      .await;
  if had_lease && lease.is_none() {
    // Central ownership rule: if terminal persistence panicked and dropped the
    // backup lease, never promote or close without confirmed lease ownership;
    // return `settled = false` so the caller routes through reconciliation.
    return (effective, None, test_view, false);
  }
  let mut settled = true;
  let needs_recovery = matches!(&effective, RestoreSettlement::NeedsRecovery { .. });
  if worker.is_fenced_open() {
    let durable_failed = matches!(
      &decided,
      RestoreSettlement::Finished(RestoreOutcome::Err(_))
    ) && effective == decided;
    if durable_failed && worker.enable_serving().is_ok() {
      worker_state = JournalWorkerState::Reopened;
    } else {
      // Terminal write failed, or promotion refused: fence admission and close
      // FencedOpen -> Closing -> Closed via `close_holding`, NEVER promoting
      // to Running (`G4`, `M1`). Report `Closed` ONLY when `close.closed` is
      // actually confirmed (`H1`, `R1`) AND lease ownership is still held.
      worker.begin_shutdown();
      let close_budget = deadline.min(RESTORE_FENCED_CLOSE_DEADLINE);
      let blocking = restore_gate().begin_blocking();
      let held = lease.take();
      let (close, returned) = worker.close_holding(close_budget, (blocking, held)).await;
      if let Some((_blocking, held)) = returned {
        lease = held;
      }
      settled = close.closed && (!had_lease || lease.is_some());
      worker_state = if close.closed {
        JournalWorkerState::Closed
      } else {
        JournalWorkerState::Open
      };
    }
  } else if needs_recovery {
    // `R1`: every `NeedsRecovery` path (including terminal-write escalation
    // while the worker is still `Running`) must fence admission immediately
    // and confirm worker closure before settlement can release ownership.
    worker.begin_shutdown();
    let close_budget = deadline.min(RESTORE_FENCED_CLOSE_DEADLINE);
    let blocking = restore_gate().begin_blocking();
    let held = lease.take();
    let (close, returned) = worker.close_holding(close_budget, (blocking, held)).await;
    if let Some((_blocking, held)) = returned {
      lease = held;
    }
    settled = close.closed && (!had_lease || lease.is_some());
    worker_state = if close.closed {
      JournalWorkerState::Closed
    } else {
      JournalWorkerState::Open
    };
  }
  settled = settled && (!had_lease || lease.is_some());
  operation.worker_state(worker_state);
  // `A-F3`: do NOT call `operation.store_effective` here. Terminal completion
  // becomes observable to `operation.settlement()` and `operation.wait()` ONLY
  // when the caller invokes `operation.complete(effective)` LAST, after gate
  // publication and backup-lease release.
  if let NativeRestoreOutcome::Failed {
    worker_state: ref mut reported,
    ..
  } = test_view
  {
    *reported = worker_state;
  }
  (effective, lease, test_view, settled)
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
#[cfg(test)]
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
  let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
  tokio::spawn(native_restore_task(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_signal,
    now,
    ops,
    deadline,
    Duration::from_millis(RESTORE_BACKUP_RETRY_BUDGET_MS),
    operation,
    reply_tx,
  ));
}

/// The restore task body: admission, acceptance handoff, pipeline and
/// settlement inline. The route stores this task's handle in the gate's slot
/// ([`start_native_restore_operation`]); [`spawn_native_restore_for_operation`]
/// spawns the same body for callers that register it themselves.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn native_restore_task(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_signal: CancellationToken,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  retry_budget: Duration,
  operation: Arc<RestoreOperation>,
  reply_tx: tokio::sync::oneshot::Sender<Result<String, BeginRestoreError>>,
) {
  // 1. First action: synchronous, non-blocking admission claim. Ownership
  //    survives unwind/cancel (RestoreGuard::Drop never clears it).
  let _permit = match restore_gate().try_acquire(Arc::clone(&worker), Arc::clone(&operation)) {
    Ok(permit) => permit,
    Err(_refused) => {
      let err = if restore_gate().admission() == RestoreAdmission::Stopped {
        BeginRestoreError::AdmissionClosed
      } else if let Some(active) = restore_gate().active_operation() {
        BeginRestoreError::Overlapping {
          operation_id: active.id().to_string(),
        }
      } else {
        BeginRestoreError::RestoreStillRunning
      };
      let _ = reply_tx.send(Err(err));
      return;
    }
  };

  // 2. Admitted backup owners + backup lease + VACUUM idle BEFORE durable
  // acceptance (`G1`), all sharing one overall deadline (`A-F4`).
  let gate_end = Instant::now() + deadline;
  if !backup_gate()
    .wait_owners_idle(remaining_until(gate_end))
    .await
  {
    refuse_pre_acceptance(
      &operation,
      reply_tx,
      BeginRestoreError::Overlapping {
        operation_id: operation.id().to_string(),
      },
    );
    return;
  }
  let lease = match backup_gate()
    .lock_after_interrupt(remaining_until(gate_end))
    .await
  {
    Some(lease) => lease,
    None => {
      refuse_pre_acceptance(
        &operation,
        reply_tx,
        BeginRestoreError::Overlapping {
          operation_id: operation.id().to_string(),
        },
      );
      return;
    }
  };
  if !backup_gate()
    .wait_vacuum_idle(remaining_until(gate_end))
    .await
  {
    refuse_pre_acceptance(
      &operation,
      reply_tx,
      BeginRestoreError::Overlapping {
        operation_id: operation.id().to_string(),
      },
    );
    return;
  }

  // 3. Durable acceptance reads `O` through `worker.submit` while admission
  //    and the backup lease are held (lease moves into the blocking closures
  //    so async abort cannot release it mid-`record_accepted`, `S-2`).
  let mut lease = Some(lease);
  let record = match accept_restore_operation_with_lease(
    restore_gate(),
    &worker,
    data_dir.clone(),
    &operation,
    Some(filename),
    &mut lease,
  )
  .await
  {
    Ok(record) => record,
    Err(err @ BeginRestoreError::AcceptanceUnknown { .. }) => {
      // Abnormal blocking-task completion during `record_accepted` leaves
      // durability uncertain (`G-A1`): do NOT release settlement ownership or
      // treat as a definite refusal; route through the four-case ledger
      // reconciliation after dropping any remaining lease handle.
      let _ = reply_tx.send(Err(err));
      drop(lease);
      let _ = reconcile_interrupted_restore(restore_gate(), &operation, Some(&worker)).await;
      if restore_gate().is_settlement_owned_by(&operation) {
        restore_gate().mark_reconcile_pending(&operation);
        shutdown_signal.cancel();
      } else if worker.is_shutdown() {
        shutdown_signal.cancel();
      }
      return;
    }
    Err(err) => {
      refuse_pre_acceptance(&operation, reply_tx, err);
      return;
    }
  };
  let preserved = unique_pre_restore_path(&data_dir, now);
  let operation_id = record.operation_id.clone();
  // 4. 202 only after durable acceptance. A client disconnect drops only rx.
  let _ = reply_tx.send(Ok(operation_id.clone()));

  // 5. Steps 8-16 inline: the pipeline returns one outcome carrying the lease.
  operation.note_local(RestoreStage::Validating);
  let outcome = perform_native_restore_pipeline(
    Arc::clone(&worker),
    data_dir,
    record,
    preserved,
    lease.expect("backup lease held through acceptance"),
    logger.clone(),
    ops,
    deadline,
    retry_budget,
    Some(Arc::clone(&operation)),
  )
  .await;

  // 6. Steps 17-19: central ownership rule -- never settle without confirmed
  // backup-lease ownership. Any lost lease (whether during the pipeline,
  // terminal persistence, or worker closure) routes through the existing
  // interrupted-restore reconciliation (blocking idle -> lease reacquisition
  // -> verified worker close -> durable terminal settlement).
  restore_gate().publish_settling();
  let lost_in_pipeline = matches!(
    &outcome,
    NativeRestoreOutcome::NeedsRecovery { lease: None, .. }
  );
  if lost_in_pipeline {
    reconcile_lost_lease_settlement(&worker, &operation, &logger, &shutdown_signal).await;
    return;
  }

  let (effective, lease, _view, settled) =
    settle_native_outcome(&worker, &operation, outcome, deadline).await;
  if lease.is_none() {
    reconcile_lost_lease_settlement(&worker, &operation, &logger, &shutdown_signal).await;
    return;
  }
  match &effective {
    RestoreSettlement::Finished(RestoreOutcome::Ok { .. }) => {
      logger.info(
        "Database restored from backup",
        &[
          ("event", json!("restore_written")),
          ("operationId", json!(operation.id())),
        ],
      );
    }
    RestoreSettlement::Finished(RestoreOutcome::Err(failure)) => {
      logger.warn(
        "Restore refused",
        &[
          ("event", json!("restore_refused")),
          ("kind", json!(failure.kind())),
        ],
      );
    }
    RestoreSettlement::NeedsRecovery { .. } => {
      logger.error(
        "Restore needs recovery",
        &[("event", json!("restore_needs_recovery"))],
      );
    }
  }
  if !settled {
    // `R1`: worker closure was not confirmed within budget. Retain
    // `settlement_owned = true` and mark `reconcile_pending = true` so
    // shutdown retries reconciliation instead of releasing ownership early.
    restore_gate().mark_reconcile_pending(&operation);
    shutdown_signal.cancel();
    drop(lease);
    return;
  }
  restore_gate().settle_and_release(effective.clone());
  if !matches!(
    effective,
    RestoreSettlement::Finished(RestoreOutcome::Err(_))
  ) || worker.is_shutdown()
  {
    shutdown_signal.cancel();
  }
  drop(lease);
  operation.complete(effective);
}

/// Routes any abnormal lost-lease completion (pipeline, terminal write, or
/// worker close) through the single existing interrupted-restore reconciliation.
async fn reconcile_lost_lease_settlement(
  worker: &Arc<DbWorker>,
  operation: &Arc<RestoreOperation>,
  logger: &SharedLogger,
  shutdown_signal: &CancellationToken,
) {
  let effective = reconcile_interrupted_restore(restore_gate(), operation, Some(worker)).await;
  if matches!(effective, RestoreSettlement::NeedsRecovery { .. }) {
    logger.error(
      "Restore needs recovery",
      &[("event", json!("restore_needs_recovery"))],
    );
  }
  if restore_gate().is_settlement_owned_by(operation) {
    restore_gate().mark_reconcile_pending(operation);
    shutdown_signal.cancel();
  } else if !matches!(
    effective,
    RestoreSettlement::Finished(RestoreOutcome::Err(_))
  ) || worker.is_shutdown()
  {
    shutdown_signal.cancel();
  }
}

/// Clean pre-acceptance refusal: releases ownership and publishes `Idle { last }`
/// preserving prior `last`, completes local waiters, never writes a ledger row.
fn refuse_pre_acceptance(
  operation: &Arc<RestoreOperation>,
  reply_tx: tokio::sync::oneshot::Sender<Result<String, BeginRestoreError>>,
  err: BeginRestoreError,
) {
  restore_gate().release_pre_acceptance(operation);
  operation.complete(RestoreSettlement::Finished(RestoreOutcome::Err(
    RestoreFailure::AdmissionClosed,
  )));
  let _ = reply_tx.send(Err(err));
}

/// Test-only route-equivalent registration (H8): synchronous slot-first
/// registration with no detached coordinator, then awaits the durability
/// reply. Production `routes.rs` performs the identical registration inline.
#[cfg(test)]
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
) -> Result<String, BeginRestoreError> {
  let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
  let op_id = requested_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
  let operation = RestoreOperation::with_id(data_dir.clone(), op_id.clone());
  {
    let Ok(mut slot) = restore_gate().handle_slot().try_lock() else {
      return Err(BeginRestoreError::RestoreStillRunning);
    };
    restore_gate()
      .spawn_registered_restore(&mut slot, || {
        tokio::spawn(native_restore_task(
          worker,
          data_dir,
          filename,
          logger,
          shutdown_signal,
          now,
          ops,
          deadline,
          Duration::from_millis(RESTORE_BACKUP_RETRY_BUDGET_MS),
          operation,
          reply_tx,
        ))
      })
      .map_err(|_| BeginRestoreError::RestoreStillRunning)?;
  }
  reply_rx
    .await
    .unwrap_or(Err(BeginRestoreError::AcceptanceUnknown {
      operation_id: op_id,
    }))
}

#[cfg(test)]
mod tests {
  use super::super::gate::{install_post_slot_release_barrier, GatePhase, RestoreGate};
  use super::super::operation::finish_restore_operation_on;
  use super::*;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::backup_service::run_backup as run_slot_backup;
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
    let outcome = run_slot_backup(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      BackupSlot::Daily,
      create_console_logger(),
    )
    .await
    .expect("backup");
    // A restore in a parallel test interrupts the process-wide backup gate,
    // and `run_backup` reports that as `Ok(BackupOutcome::Err)`: the slot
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

  /// H5: production acceptance (`accept_restore_operation`, reading `O`
  /// through `DbWorker`) fails closed when the live generation is unavailable
  /// or unreadable instead of substituting `baseline`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn h5_missing_or_unreadable_live_generation_fails_closed() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("h5").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let gate = RestoreGate::new();
    // No worker available (live generation cannot be read through DbWorker)
    // -> HistoryUnavailable, never silently substituted with `baseline`.
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    let err = accept_restore_operation(&gate, &worker, dir.path().to_path_buf(), &operation, None)
      .await
      .expect_err("a closed worker must fail closed");
    assert!(
      matches!(err, BeginRestoreError::HistoryUnavailable { .. }),
      "{err:?}"
    );
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("worker reopens");
    // Malformed stored generation -> HistoryUnavailable (read_generation_strict).
    worker
      .submit(|conn| {
        conn.execute(
          "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, 'not-json')",
          [crate::core::config::SETTINGS_KEY_RESTORE_GENERATION],
        )?;
        Ok(())
      })
      .await
      .expect("corrupt the generation row");
    let err = accept_restore_operation(&gate, &worker, dir.path().to_path_buf(), &operation, None)
      .await
      .expect_err("a malformed generation must fail closed");
    assert!(
      matches!(err, BeginRestoreError::HistoryUnavailable { .. }),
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

    // Join the registered restore task directly (no sleeps, and immune to the
    // `Settled -> Idle { last }` watch transition from `L-A1`).
    assert!(
      restore_gate()
        .join_restore_task(Duration::from_secs(30))
        .await
        .expect("the handle slot lock is never held across an await"),
      "the restore task did not finish"
    );
    let settlement = restore_gate()
      .phase()
      .last_settlement()
      .cloned()
      .expect("the restore task published its terminal settlement");
    assert!(
      matches!(
        settlement,
        RestoreSettlement::Finished(RestoreOutcome::Ok { .. })
      ),
      "the restore settled as {settlement:?}"
    );
    assert!(
      matches!(restore_gate().phase(), GatePhase::Idle { last: Some(_) }),
      "the gate returned to Idle preserving last settlement"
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

  // -------------------------------------------------------------------------
  // Group A deterministic barrier tests (no timing sleeps)
  // -------------------------------------------------------------------------

  fn poll_once_parked<F>(future: &mut std::pin::Pin<&mut F>, why: &str)
  where
    F: std::future::Future + ?Sized,
  {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(
      future.as_mut().poll(&mut cx).is_pending(),
      "{why}: expected the future to be parked"
    );
  }

  /// Acceptance and terminal-persistence blocking work both register their
  /// guard on the gate passed in, and `wait_blocking_idle()` gates
  /// reconciliation until every such body finishes.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn blocking_guards_of_acceptance_and_terminal_write_gate_reconciliation() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("guard-accept-terminal").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());

    // 1. Acceptance registers its own guard on `gate` (0 before/after).
    assert_eq!(gate.blocking_active(), 0);
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    let record = accept_restore_operation(
      &gate,
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");
    assert_eq!(record.operation_id, operation.id());
    assert_eq!(
      gate.blocking_active(),
      0,
      "acceptance guard dropped on exit"
    );

    // 2. Terminal persistence registers its guard on `gate` too.
    let decided = RestoreSettlement::NeedsRecovery {
      detail: "interrupted before terminal write".to_string(),
    };
    let effective = finish_restore_operation_on(&gate, &operation, decided.clone()).await;
    assert_eq!(effective, decided);
    assert_eq!(gate.blocking_active(), 0, "terminal guard dropped on exit");
    assert_eq!(
      operation.settlement(),
      None,
      "gate-owned H4: terminal write returns effective but does not store it in memory before worker transition"
    );

    // 3. Held blocking body (acceptance or terminal writer) parks reconciliation.
    let held_guard = gate.begin_blocking();
    let mut reconcile = std::pin::pin!(reconcile_interrupted_restore(
      &gate,
      &operation,
      Some(&worker)
    ));
    poll_once_parked(&mut reconcile, "a held blocking writer");
    assert_eq!(gate.blocking_active(), 1);
    drop(held_guard);
    let settled = tokio::time::timeout(Duration::from_secs(10), reconcile)
      .await
      .expect("reconciliation completes once blocking work exits");
    assert_eq!(settled, decided, "existing terminal record is adopted");
    assert_eq!(operation.wait().await, decided);
    assert!(!gate.is_settlement_owned());
  }

  /// Case (1) missing `accepted` record: no terminal write, prior `last`
  /// preserved, `operation.wait()` completes locally as cancelled.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn reconcile_case_missing_accepted_record_preserves_prior_last() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("reconcile-missing").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let prior = RestoreSettlement::NeedsRecovery {
      detail: "earlier recovery".to_string(),
    };
    gate.publish_settled(prior.clone());
    gate.publish_restoring();
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    let waiter = {
      let operation = Arc::clone(&operation);
      tokio::spawn(async move { operation.wait().await })
    };

    let reconciliation = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert!(matches!(
      &reconciliation,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed))
    ));
    assert_eq!(waiter.await.expect("waiter"), reconciliation);
    assert!(matches!(gate.phase(), GatePhase::Idle { last } if last == Some(prior)));
    assert!(!gate.is_settlement_owned());
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    assert!(
      ledger.find(operation.id()).expect("read").is_none(),
      "no terminal row is written for a pre-acceptance interruption"
    );
  }

  /// Case (2) existing terminal record + interruption after durable `Failed`
  /// before `enable_serving`: adopt without writing again and close `FencedOpen`
  /// cleanly without ever promoting to `Running` (`G4`).
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn reconcile_case_existing_terminal_failed_closes_fenced_worker() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("reconcile-fenced-failed").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      &gate,
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    assert!(worker.close(Duration::from_secs(10)).await.closed);
    worker
      .reopen_fenced(Duration::from_secs(10))
      .await
      .expect("fenced reopen");
    assert!(worker.is_fenced_open(), "worker is privately reopened");
    let decided = RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "the copy was refused".to_string(),
      reopen_error: None,
    }));
    let effective = finish_restore_operation_on(&gate, &operation, decided.clone()).await;
    assert_eq!(
      effective, decided,
      "durable Failed written while FencedOpen"
    );
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    let before = ledger
      .find(operation.id())
      .expect("read")
      .expect("record")
      .clone();
    assert_eq!(before.stage, LedgerStage::Failed);
    drop(ledger);

    // Interruption window: durable Failed exists, worker still FencedOpen.
    let settled = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert_eq!(settled, decided);
    assert!(
      !worker.is_fenced_open(),
      "the fence must be settled cleanly"
    );
    assert!(worker.is_shutdown(), "the worker must never resume serving");
    assert!(matches!(
      worker
        .submit(|conn| Ok(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
        .await,
      Err(crate::core::error::CoreError::WorkerShutdown)
    ));
    assert_eq!(operation.wait().await, decided);
    assert!(matches!(gate.phase(), GatePhase::Idle { last } if last == Some(decided)));
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    let after = ledger
      .find(operation.id())
      .expect("read")
      .expect("record")
      .clone();
    assert_eq!(after.stage, before.stage);
    assert_eq!(
      after.updated_at, before.updated_at,
      "no second terminal write"
    );
  }

  /// Case (3) accepted unresolved record: write `NeedsRecovery` once, close
  /// any `FencedOpen` worker without promoting, and complete waiters.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn reconcile_case_accepted_unresolved_writes_needs_recovery_and_closes_fence() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("reconcile-unresolved").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      &gate,
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    worker
      .reopen_fenced(Duration::from_secs(10))
      .await
      .expect("fenced reopen");

    let settled = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert!(matches!(settled, RestoreSettlement::NeedsRecovery { .. }));
    assert!(
      !worker.is_fenced_open(),
      "FencedOpen closed without promotion"
    );
    assert!(worker.is_shutdown(), "worker stays closed");
    assert_eq!(operation.wait().await, settled);
    assert!(matches!(gate.phase(), GatePhase::Idle { last } if last == Some(settled.clone())));
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    let record = ledger.find(operation.id()).expect("read").expect("record");
    assert_eq!(record.stage, LedgerStage::NeedsRecovery);
  }

  /// Case (4) unreadable ledger: latch `history_unavailable`, settle
  /// `NeedsRecovery` in memory, and complete waiters without a write.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn reconcile_case_unreadable_ledger_latches_history() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("reconcile-unreadable").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    for suffix in ["", "-wal", "-shm"] {
      let _ = std::fs::remove_file(dir.path().join(format!("restore-control.sqlite{suffix}")));
    }
    let waiter = {
      let operation = Arc::clone(&operation);
      tokio::spawn(async move { operation.wait().await })
    };
    let settled = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert!(matches!(settled, RestoreSettlement::NeedsRecovery { .. }));
    assert_eq!(waiter.await.expect("waiter"), settled);
    assert!(matches!(gate.phase(), GatePhase::Idle { last } if last == Some(settled)));
    assert!(
      matches!(
        accept_restore_operation(&gate, &worker, dir.path().to_path_buf(), &operation, None).await,
        Err(BeginRestoreError::HistoryUnavailable { .. })
      ),
      "the history-unavailable latch refuses further restores"
    );
  }

  /// A native guard's `Drop` (task panic/cancel unwind) must not release
  /// settlement ownership or make `GatePhase` look settled; only 4-case
  /// reconciliation releases the barrier.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn native_guard_drop_never_lets_shutdown_pass_before_reconciliation() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("native-guard-drop").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    let mut shutdown = std::pin::pin!(gate.begin_shutdown(Duration::from_millis(300)));
    // First poll closes admission synchronously before its first await.
    poll_once_parked(&mut shutdown, "the native task still owns settlement");
    assert_eq!(gate.admission(), RestoreAdmission::Stopped);
    drop(permit); // simulate native task panic/cancel unwind
    let outcome = tokio::time::timeout(Duration::from_secs(5), shutdown)
      .await
      .expect("bound must expire");
    assert!(outcome.is_err(), "Drop must not let the barrier pass");
    assert!(gate.is_settlement_owned(), "ownership survives Drop");
    assert!(matches!(gate.phase(), GatePhase::Restoring));
    assert_eq!(
      gate.admission(),
      RestoreAdmission::Running,
      "deferred reopens"
    );

    let settled = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert!(matches!(
      settled,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed))
    ));
    assert!(!gate.is_settlement_owned());
    assert!(matches!(gate.phase(), GatePhase::Idle { last: None }));
    let mut barrier = gate
      .begin_shutdown(Duration::from_secs(5))
      .await
      .expect("barrier follows reconciliation");
    barrier.commit();
  }

  /// Admission closure before a task's admission claim prevents any durable
  /// `accepted` row and never stores a refusal in `GatePhase::Idle { last }`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn shutdown_before_admission_claim_writes_no_accepted_row() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("admission-before-shutdown").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let (start_tx, start_rx) = tokio::sync::oneshot::channel::<()>();
    {
      let mut slot = gate.handle_slot().try_lock().expect("free slot");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker);
      let task_operation = Arc::clone(&operation);
      gate
        .spawn_registered_restore(&mut slot, || {
          tokio::spawn(async move {
            let _ = start_rx.await;
            let _ = task_gate.try_acquire(task_worker, task_operation);
          })
        })
        .expect("registered");
    }
    let mut barrier = gate
      .begin_shutdown(Duration::from_secs(5))
      .await
      .expect("admission closes while the task has not yet claimed admission");
    assert_eq!(gate.admission(), RestoreAdmission::Stopped);
    start_tx.send(()).expect("release the task");
    assert!(
      gate
        .join_restore_task(Duration::from_secs(5))
        .await
        .expect("slot locks"),
      "task finishes after the admission refusal"
    );
    assert!(matches!(gate.phase(), GatePhase::Idle { last: None }));
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    assert!(
      ledger.find(operation.id()).expect("read").is_none(),
      "no accepted row can be written after shutdown acceptance"
    );
    barrier.commit();
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// H-A1: aborting the async restore task mid-`leased_step` must NOT release
  /// the backup lease or let `wait_blocking_idle()` observe `0` while the
  /// blocking closure is still running.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn h_a1_leased_step_holds_backup_lease_and_blocking_guard_after_async_abort() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("backup lease");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

    let task = tokio::spawn(async move {
      let mut lease = Some(lease);
      let _ = leased_step(&mut lease, move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
      })
      .await;
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }
    assert!(restore_gate().blocking_active() >= 1);

    // Abort the async restore task while `spawn_blocking` is still parked.
    task.abort();
    let join_err = task.await.expect_err("task was aborted");
    assert!(join_err.is_cancelled());

    // Both the blocking-activity guard and the backup lease remain held.
    let mut idle_wait = std::pin::pin!(restore_gate().wait_blocking_idle());
    poll_once_parked(&mut idle_wait, "blocking closure still running after abort");
    let mut next_lease = std::pin::pin!(backup_gate().lock_after_interrupt(Duration::from_secs(5)));
    poll_once_parked(&mut next_lease, "backup lease still held after abort");

    // Once the blocking closure exits, both release deterministically.
    release_tx.send(()).expect("release blocking closure");
    tokio::time::timeout(Duration::from_secs(10), idle_wait)
      .await
      .expect("wait_blocking_idle completes after blocking exit");
    let reacquired = tokio::time::timeout(Duration::from_secs(10), next_lease)
      .await
      .expect("backup lease releases after blocking exit");
    assert!(reacquired.is_some());
  }

  /// M-A1: when durable `Failed` is recorded and the worker cannot resume
  /// serving (remains closed), `settle_native_outcome` adopts the durable
  /// `Failed` settlement rather than overwriting it with `NeedsRecovery`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m_a1_durable_failed_with_closed_worker_adopts_failed_without_needs_recovery() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m-a1").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      &gate,
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");
    assert!(worker.close(Duration::from_secs(10)).await.closed);

    let outcome = NativeRestoreOutcome::Failed {
      detail: "maintenance open refused".to_string(),
      reopen_error: Some("worker could not resume serving".to_string()),
      worker_state: JournalWorkerState::Closed,
      lease: None,
    };
    let (effective, _lease, _view, settled) =
      settle_native_outcome(&worker, &operation, outcome, Duration::from_secs(10)).await;
    assert!(settled);
    assert!(matches!(
      effective,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { .. }))
    ));
    assert_eq!(operation.settlement(), Some(effective));
    assert!(worker.is_shutdown());
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
    let record = ledger.find(operation.id()).expect("read").expect("record");
    assert_eq!(record.stage, LedgerStage::Failed);
  }

  /// M-A2 & M-A3: if the restore task panics after `settle_and_release` (with
  /// `store_effective` already called) and before `operation.complete`,
  /// `join_restore_task` reconciliation wakes parked `operation.wait()` callers
  /// with the published settlement and leaves `active_worker` cleared.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m_a2_reconcile_wakes_waiter_when_task_panics_after_settle_and_release() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m-a2").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let expected = RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: dir.path().join("pre-restore.sqlite"),
      checkpoint_warning: None,
    });

    // Park a waiter BEFORE the task runs.
    let waiter = {
      let operation = Arc::clone(&operation);
      tokio::spawn(async move { operation.wait().await })
    };
    tokio::task::yield_now().await;

    {
      let mut slot = gate.handle_slot().try_lock().expect("free slot");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker);
      let task_op = Arc::clone(&operation);
      let task_settlement = expected.clone();
      gate
        .spawn_registered_restore(&mut slot, || {
          tokio::spawn(async move {
            let _permit = task_gate
              .try_acquire(task_worker, Arc::clone(&task_op))
              .expect("admitted");
            // Matches production ordering (`A-F3`): settle_and_release runs
            // before operation.complete; simulate panic in that window.
            task_gate.settle_and_release(task_settlement);
            panic!("simulated panic between settle_and_release and operation.complete");
          })
        })
        .expect("registered");
    }

    assert!(
      gate
        .join_restore_task(Duration::from_secs(10))
        .await
        .expect("slot locks"),
      "panicked task is joined and reconciled"
    );
    let observed = tokio::time::timeout(Duration::from_secs(5), waiter)
      .await
      .expect("waiter must not hang")
      .expect("waiter did not panic");
    assert_eq!(observed, expected);
    assert!(matches!(
      gate.phase(),
      GatePhase::Idle { last } if last == Some(expected)
    ));
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// L-A3: a refused `try_acquire` inside `native_restore_task` returns the
  /// refusal error on `reply_tx` without storing a synthetic settlement on the
  /// never-accepted `RestoreOperation`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn l_a3_refused_try_acquire_leaves_operation_without_synthetic_settlement() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("l-a3").await;
    let holder_op = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _holder_permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&holder_op))
      .expect("holder admitted");

    let refused_op = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    native_restore_task(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      create_console_logger(),
      CancellationToken::new(),
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
      Duration::from_secs(10),
      Duration::from_millis(500),
      Arc::clone(&refused_op),
      reply_tx,
    )
    .await;

    let reply = reply_rx.await.expect("reply sent");
    assert!(matches!(
      reply,
      Err(BeginRestoreError::Overlapping { ref operation_id }) if operation_id == holder_op.id()
    ));
    assert!(
      refused_op.settlement().is_none(),
      "a never-accepted refused operation must not record a synthetic settlement"
    );

    restore_gate().release_pre_acceptance(&holder_op);
    assert!(worker.close(Duration::from_secs(10)).await.closed);
  }

  /// H-A1 (`worker.close()` path): aborting the async restore task while
  /// `worker.close()` is draining an in-flight DB job inside `leased_step`
  /// keeps both the backup lease and `wait_blocking_idle()` held until the
  /// worker finishes closing.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn h_a1_worker_close_inside_leased_step_holds_lease_and_guard_until_close_finishes() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (_dir, worker) = fixture("h-a1-close").await;
    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("backup lease");

    let (in_db_tx, in_db_rx) = std::sync::mpsc::channel::<()>();
    let (release_db_tx, release_db_rx) = std::sync::mpsc::channel::<()>();
    let blocked_job = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move {
        let _ = worker
          .submit(move |_conn| {
            let _ = in_db_tx.send(());
            let _ = release_db_rx.recv();
            Ok(())
          })
          .await;
      })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while in_db_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    let close_worker = Arc::clone(&worker);
    let close_task = tokio::spawn(async move {
      let blocking = restore_gate().begin_blocking();
      let _ = close_worker
        .close_holding(Duration::from_secs(10), (blocking, Some(lease)))
        .await;
    });
    while !worker.is_shutdown() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Abort the async restore task while `worker.close_holding()` is draining.
    close_task.abort();
    assert!(close_task.await.expect_err("aborted").is_cancelled());

    let mut idle_wait = std::pin::pin!(restore_gate().wait_blocking_idle());
    poll_once_parked(
      &mut idle_wait,
      "worker.close_holding() still draining after abort",
    );
    let mut next_lease = std::pin::pin!(backup_gate().lock_after_interrupt(Duration::from_secs(5)));
    poll_once_parked(
      &mut next_lease,
      "backup lease held during worker.close_holding()",
    );

    // Release the in-flight DB job; close completes, then both guard and lease release.
    release_db_tx.send(()).expect("release DB job");
    blocked_job.await.expect("DB job finished");
    tokio::time::timeout(Duration::from_secs(10), idle_wait)
      .await
      .expect("wait_blocking_idle completes once worker.close_holding() exits");
    assert!(tokio::time::timeout(Duration::from_secs(10), next_lease)
      .await
      .expect("backup lease releases once worker.close_holding() exits")
      .is_some());
    assert!(worker.is_shutdown());
  }

  /// M2 (1) + H4: observe `worker.submit()` rejection AND `operation.settlement()`
  /// remaining `None` *during* the actual `record_terminal` blocking write.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m2_worker_rejects_submit_and_hides_settlement_during_terminal_persistence() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m2-terminal-fence").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    worker
      .reopen_fenced(Duration::from_secs(10))
      .await
      .expect("fenced reopen");

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    install_terminal_write_hook(move || {
      let _ = entered_tx.send(());
      let _ = release_rx.recv();
    });

    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease");
    let settle_worker = Arc::clone(&worker);
    let settle_op = Arc::clone(&operation);
    let settle_task = tokio::spawn(async move {
      let outcome = NativeRestoreOutcome::Failed {
        detail: "rollback verified".to_string(),
        reopen_error: None,
        worker_state: JournalWorkerState::Reopened,
        lease: Some(lease),
      };
      let (effective, lease, _view, settled) =
        settle_native_outcome(&settle_worker, &settle_op, outcome, Duration::from_secs(10)).await;
      assert!(settled);
      restore_gate().settle_and_release(effective.clone());
      drop(lease);
      settle_op.complete(effective);
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Mid-`record_terminal`: worker is still FencedOpen and settlement is NOT yet observable.
    assert!(worker.is_fenced_open());
    assert!(matches!(
      worker
        .submit(|conn| Ok(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
        .await,
      Err(crate::core::error::CoreError::WorkerShutdown)
    ));
    assert!(
      operation.settlement().is_none(),
      "settlement must not become observable before worker promotion finishes (H4)"
    );

    release_tx.send(()).expect("release terminal write");
    settle_task.await.expect("settle finished");
    assert!(!worker.is_fenced_open());
    assert_eq!(
      worker
        .submit(|conn| Ok(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
        .await
        .expect("worker serves after durable Failed"),
      1
    );
    assert!(operation.settlement().is_some());
  }

  /// M2 (2) + C2: cancelling the async task during the actual `record_terminal`
  /// blocking write keeps both `RestoreBlockingGuard` and `BackupGuard` held
  /// until the blocking write finishes.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m2_cancel_during_terminal_write_keeps_backup_lease_held() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m2-terminal-cancel").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      &gate,
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    install_terminal_write_hook(move || {
      let _ = entered_tx.send(());
      let _ = release_rx.recv();
    });

    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease");
    let task_gate = gate.clone();
    let task_op = Arc::clone(&operation);
    let write_task = tokio::spawn(async move {
      let mut lease = Some(lease);
      let decided = RestoreSettlement::NeedsRecovery {
        detail: "terminal write test".to_string(),
      };
      let _ = finish_restore_operation_with_lease(&task_gate, &task_op, decided, &mut lease).await;
    });

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Abort the supervising async task while `record_terminal` is mid-write.
    write_task.abort();
    assert!(write_task.await.expect_err("aborted").is_cancelled());

    let mut idle_wait = std::pin::pin!(gate.wait_blocking_idle());
    poll_once_parked(&mut idle_wait, "blocking guard held during record_terminal");
    let mut next_lease = std::pin::pin!(backup_gate().lock_after_interrupt(Duration::from_secs(5)));
    poll_once_parked(
      &mut next_lease,
      "backup lease held during record_terminal (C2)",
    );

    release_tx.send(()).expect("release terminal write");
    tokio::time::timeout(Duration::from_secs(10), idle_wait)
      .await
      .expect("blocking idle after terminal write exits");
    assert!(tokio::time::timeout(Duration::from_secs(10), next_lease)
      .await
      .expect("backup lease releases after terminal write exits")
      .is_some());
    gate.release_to_idle(None, Some(&operation));
  }

  /// M2 (3) + C1 + H2: real supervised-task panic with a timed-out first
  /// reconciliation retries cleanly even after the handle was consumed, and a
  /// duplicate-ID attempt with a different `target_generation` never adopts or
  /// modifies the earlier attempt's durable ledger record.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m2_real_panic_retries_after_timeout_and_duplicate_attempt_does_not_adopt() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m2-panic-retry-h2").await;
    let gate = RestoreGate::new();
    let shared_id = operation_id();
    let op1 = RestoreOperation::with_id(dir.path().to_path_buf(), shared_id.clone());

    // Hold a blocking guard so the first reconciliation times out after the
    // panicked handle is consumed from the slot (`C1`).
    let blocker = gate.begin_blocking();
    let (panicked_tx, panicked_rx) = std::sync::mpsc::channel::<()>();
    {
      let mut slot = gate.handle_slot().try_lock().expect("slot free");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker);
      let task_op = Arc::clone(&op1);
      let task_dir = dir.path().to_path_buf();
      gate
        .spawn_registered_restore(&mut slot, move || {
          tokio::spawn(async move {
            let _permit = task_gate
              .try_acquire(Arc::clone(&task_worker), Arc::clone(&task_op))
              .expect("admitted");
            accept_restore_operation(
              &task_gate,
              &task_worker,
              task_dir,
              &task_op,
              Some("rtwiki-backup-daily".to_string()),
            )
            .await
            .expect("accepted");
            let _ = panicked_tx.send(());
            panic!("simulated supervised restore panic");
          })
        })
        .expect("registered");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while panicked_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // First join consumes the panicked handle, starts reconciliation, and times out.
    assert!(
      !gate
        .join_restore_task(Duration::from_millis(30))
        .await
        .expect("join"),
      "first reconciliation must time out while blocking guard is held"
    );
    assert!(
      gate.is_settlement_owned(),
      "ownership retained after timeout"
    );
    assert!(
      gate.handle_slot().try_lock().expect("slot").is_none(),
      "handle was consumed, yet retry must still reconcile via reconcile_pending (C1)"
    );

    // Release blocker: second join retries reconciliation even with empty slot.
    drop(blocker);
    assert!(gate
      .join_restore_task(Duration::from_secs(10))
      .await
      .expect("retry join"));
    assert!(!gate.is_settlement_owned());
    assert!(worker.is_shutdown(), "worker fenced and closed on recovery");
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger");
    let before = ledger.find(&shared_id).expect("read").expect("op1 row");
    assert_eq!(before.stage, LedgerStage::NeedsRecovery);
    drop(ledger);

    // H2: a second attempt reusing `shared_id` (different `target_generation`)
    // interrupted before acceptance must NOT adopt or mutate `op1`'s record.
    let op2 = RestoreOperation::with_id(dir.path().to_path_buf(), shared_id.clone());
    assert_ne!(op1.target_generation(), op2.target_generation());
    let _permit2 = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&op2))
      .expect("admitted");
    let settled2 = reconcile_interrupted_restore(&gate, &op2, Some(&worker)).await;
    assert!(matches!(
      settled2,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed))
    ));
    assert!(!gate.is_settlement_owned());
    // Prior `last` (op1's NeedsRecovery) must be preserved, and op1's ledger row untouched.
    assert!(matches!(
      gate.phase(),
      GatePhase::Idle {
        last: Some(RestoreSettlement::NeedsRecovery { .. })
      }
    ));
    let ledger = ControlLedger::open_existing(dir.path()).expect("ledger");
    let after = ledger.find(&shared_id).expect("read").expect("op1 row");
    assert_eq!(after.stage, before.stage);
    assert_eq!(after.updated_at, before.updated_at);
  }

  /// M2 (4) + H1: unreadable-ledger reconciliation fences and closes the worker.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m2_unreadable_ledger_reconciliation_fences_and_closes_worker() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m2-unreadable-fence").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = gate
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    for suffix in ["", "-wal", "-shm"] {
      let _ = std::fs::remove_file(dir.path().join(format!("restore-control.sqlite{suffix}")));
    }

    assert!(!worker.is_shutdown(), "worker starts live");
    let settled = reconcile_interrupted_restore(&gate, &operation, Some(&worker)).await;
    assert!(matches!(settled, RestoreSettlement::NeedsRecovery { .. }));
    assert!(
      worker.is_shutdown(),
      "unreadable-ledger reconciliation must fence and close the worker (H1)"
    );
    assert!(matches!(
      worker
        .submit(|conn| Ok(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
        .await,
      Err(crate::core::error::CoreError::WorkerShutdown)
    ));
    assert!(!gate.is_settlement_owned());
  }

  /// M2 (5) + C1: cancelling `join_restore_task` mid-await retains the handle
  /// in the slot so a subsequent join can still observe and reconcile a panic.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn m2_join_restore_task_cancel_retains_handle_in_slot() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("m2-join-cancel").await;
    let gate = RestoreGate::new();
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    {
      let mut slot = gate.handle_slot().try_lock().expect("slot free");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker);
      let task_op = Arc::clone(&operation);
      gate
        .spawn_registered_restore(&mut slot, move || {
          tokio::spawn(async move {
            let _permit = task_gate
              .try_acquire(task_worker, task_op)
              .expect("admitted");
            let _ = release_rx.await;
            panic!("panic after join caller cancelled");
          })
        })
        .expect("registered");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !gate.is_settlement_owned() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Start `join_restore_task`, poll once so it awaits the handle in place,
    // then drop the future (simulating cancellation).
    {
      let mut join_fut = std::pin::pin!(gate.join_restore_task(Duration::from_secs(10)));
      poll_once_parked(&mut join_fut, "handle still running");
    }

    // Handle must still be retained in the slot (not detached!).
    assert!(
      gate.handle_slot().try_lock().expect("slot").is_some(),
      "dropping join_restore_task must retain the handle in the slot (C1)"
    );

    // Let the task panic; a second `join_restore_task` observes and reconciles it.
    release_tx.send(()).expect("release task");
    assert!(gate
      .join_restore_task(Duration::from_secs(10))
      .await
      .expect("retry join"));
    assert!(!gate.is_settlement_owned());
  }

  /// R1: a `NeedsRecovery` settlement while the worker is still `Running` must
  /// fence admission immediately, retain ownership via `reconcile_pending` when
  /// closure is unconfirmed, and release ownership only once retry confirms close.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn r1_needs_recovery_fences_running_worker_and_retains_ownership_until_close_confirmed() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("r1-unconfirmed-close").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    // Hold the running worker thread inside a job so bounded close times out.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let held_worker = Arc::clone(&worker);
    let blocker_job = tokio::spawn(async move {
      let _ = held_worker
        .submit(move |_conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          Ok(())
        })
        .await;
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease");
    let outcome = NativeRestoreOutcome::NeedsRecovery {
      detail: "simulated recovery on running worker".to_string(),
      lease: Some(lease),
    };
    let (_effective, lease, _view, settled) =
      settle_native_outcome(&worker, &operation, outcome, Duration::from_millis(30)).await;
    assert!(!settled, "unconfirmed close must NOT report settled (R1)");
    assert!(
      worker.is_shutdown(),
      "NeedsRecovery must immediately fence a Running worker (R1)"
    );
    assert!(
      operation.settlement().is_none(),
      "unconfirmed close must NOT expose terminal settlement prematurely (R1/H4)"
    );
    restore_gate().mark_reconcile_pending(&operation);
    drop(lease);
    assert!(
      restore_gate().is_settlement_owned(),
      "ownership must remain held until worker closure is confirmed (R1)"
    );

    // Release the worker job; retry reconciliation confirms closure and settles.
    release_tx.send(()).expect("release worker job");
    blocker_job.await.expect("blocker job done");
    assert!(restore_gate()
      .join_restore_task(Duration::from_secs(10))
      .await
      .expect("retry join"));
    assert!(!restore_gate().is_settlement_owned());
    assert!(matches!(
      operation.settlement(),
      Some(RestoreSettlement::NeedsRecovery { .. })
    ));
  }

  /// R2: a waiting reconciler and a stale `release_to_idle` call for an earlier
  /// operation must never clobber a newer active restore operation.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn r2_stale_reconciler_and_release_to_idle_do_not_clobber_newer_operation() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir1, worker1) = fixture("r2-stale-op1").await;
    let (dir2, worker2) = fixture("r2-active-op2").await;
    let gate = RestoreGate::new();
    let op1 = RestoreOperation::with_id(dir1.path().to_path_buf(), operation_id());
    let _permit1 = gate
      .try_acquire(Arc::clone(&worker1), Arc::clone(&op1))
      .expect("op1 admitted");

    // Hold `reconcile_mutex` so a stale reconciler for `op1` parks behind it.
    let reconcile_hold = gate.reconcile_mutex().lock().await;
    let stale_gate = gate.clone();
    let stale_op = Arc::clone(&op1);
    let stale_worker = Arc::clone(&worker1);
    let stale_task = tokio::spawn(async move {
      reconcile_interrupted_restore(&stale_gate, &stale_op, Some(&stale_worker)).await
    });
    tokio::task::yield_now().await;

    // Release `op1` and start a brand-new `op2`.
    gate.release_to_idle(None, Some(&op1));
    let op2 = RestoreOperation::with_id(dir2.path().to_path_buf(), operation_id());
    let _permit2 = gate
      .try_acquire(Arc::clone(&worker2), Arc::clone(&op2))
      .expect("op2 admitted");

    // Stale `release_to_idle` for `op1` must be a complete no-op while `op2` owns the gate.
    gate.release_to_idle(None, Some(&op1));
    assert!(gate.is_settlement_owned_by(&op2));
    assert!(gate.is_restore_in_progress());
    assert_eq!(gate.phase(), GatePhase::Restoring);

    // Unblock the waiting stale reconciler for `op1`; it must revalidate and exit untouched.
    drop(reconcile_hold);
    let _ = stale_task.await.expect("stale reconciler exited");
    assert!(gate.is_settlement_owned_by(&op2));
    assert!(gate.is_restore_in_progress());
    assert_eq!(gate.phase(), GatePhase::Restoring);
    assert!(!worker2.is_shutdown());

    gate.release_to_idle(None, Some(&op2));
  }

  /// R3: an ordinary backup attempted while a restore still owns settlement
  /// (even when `backup_gate()` itself is free during the cancel/reconcile gap)
  /// must be refused until settlement releases ownership.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn r3_backup_refused_during_unresolved_restore_reconciliation_gap() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("r3-backup-fence").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");

    // Backup gate is NOT held here (simulating the gap after a cancelled
    // blocking closure drops its lease and before reconciliation re-acquires it).
    let logger = create_console_logger();
    let outcome = run_slot_backup(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      crate::features::backup::models::BackupSlot::Daily,
      Arc::clone(&logger),
    )
    .await
    .expect("classified backup refusal");
    assert!(matches!(
      outcome,
      crate::features::backup::models::BackupOutcome::Err {
        reason: crate::features::backup::models::BackupFailure::Unavailable,
        ..
      }
    ));

    // Once restore releases ownership, ordinary backups are admitted again.
    restore_gate().release_pre_acceptance(&operation);
    let after = run_slot_backup(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      crate::features::backup::models::BackupSlot::Daily,
      logger,
    )
    .await
    .expect("backup runs after release");
    assert!(after.is_ok());
  }

  /// Group B + R3: a backup admitted before restore acceptance that queues
  /// behind a held lease must re-check `restore_gate().is_restore_in_progress()`
  /// after acquiring the lease and refuse with `BackupFailure::Unavailable`
  /// without touching SQLite.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn r3_queued_backup_rechecks_restore_in_progress_after_acquire_without_touching_sqlite() {
    use crate::features::backup::backup_service::{run_backup_on, BackupGate};
    use crate::features::backup::models::{BackupFailure, BackupOutcome, BackupSlot};

    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("r3-queued-backup-recheck").await;
    let restore = RestoreGate::new();
    let gate = BackupGate::with_restore_gate(restore.clone());
    let held = gate.acquire().await;

    let logger = create_console_logger();
    let worker_for_task = Arc::clone(&worker);
    let dir_for_task = dir.path().to_path_buf();
    let gate_for_task = gate.clone();
    let backup = tokio::spawn(async move {
      run_backup_on(
        gate_for_task,
        worker_for_task,
        dir_for_task,
        BackupSlot::Weekly,
        logger,
      )
      .await
    });

    // Wait deterministically until the backup owner is admitted and queued.
    let deadline = Instant::now() + Duration::from_secs(5);
    while gate.admitted_owners() == 0 {
      assert!(Instant::now() < deadline, "backup owner never admitted");
      tokio::task::yield_now().await;
    }

    // Restore takes ownership while the backup is queued, then the lease drops.
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("restore admitted");
    drop(held);

    let outcome = backup
      .await
      .expect("backup task joins")
      .expect("classified backup refusal");
    assert!(
      matches!(
        outcome,
        BackupOutcome::Err {
          reason: BackupFailure::Unavailable,
          ..
        }
      ),
      "queued backup must refuse after acquire when restore is in progress: {outcome:?}"
    );
    assert!(
      !crate::features::backup::slot_path(dir.path(), BackupSlot::Weekly).exists(),
      "refused queued backup must not write the weekly slot"
    );
    assert_eq!(gate.admitted_owners(), 0);

    restore.release_pre_acceptance(&operation);
  }

  /// R4: an unaccepted duplicate `operation_id` attempt must neither wake via
  /// an earlier attempt's settlement in waiter fallback nor shadow the earlier
  /// durable operation in `live_restore_status`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn r4_unaccepted_duplicate_id_neither_wakes_with_prior_settlement_nor_shadows_status_cache()
  {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("r4-duplicate-identity").await;
    let shared_id = operation_id();

    // Settle `op1` durably with `NeedsRecovery`.
    let op1 = RestoreOperation::with_id(dir.path().to_path_buf(), shared_id.clone());
    let _permit1 = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&op1))
      .expect("op1 admitted");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &op1,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("op1 accepted");
    let settled1 = RestoreSettlement::NeedsRecovery {
      detail: "op1 durable needs_recovery".to_string(),
    };
    let _ = super::super::operation::finish_restore_operation(&op1, settled1.clone()).await;
    restore_gate().settle_and_release(settled1.clone());
    op1.complete(settled1);

    let cached_before = super::super::operation::live_restore_status(Some(&shared_id))
      .expect("op1 cached in completed status");
    assert_eq!(cached_before.stage, RestoreStage::NeedsRecovery);

    // Reconcile an unaccepted duplicate `op2` reusing `shared_id`.
    let op2 = RestoreOperation::with_id(dir.path().to_path_buf(), shared_id.clone());
    assert_ne!(op1.target_generation(), op2.target_generation());
    let _permit2 = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&op2))
      .expect("op2 admitted");
    let settled2 = reconcile_interrupted_restore(restore_gate(), &op2, Some(&worker)).await;
    assert!(matches!(
      settled2,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed))
    ));

    // `op2` must NOT have entered `REGISTRY.completed` or shadowed `op1`.
    let cached_after = super::super::operation::live_restore_status(Some(&shared_id))
      .expect("op1 still visible in completed status");
    assert_eq!(cached_after.stage, RestoreStage::NeedsRecovery);

    // Waiter fallback (`wake_completed_last_operation`) must check exact
    // `(operation_id, target_generation)` and NOT wake `op3` with `op1`'s settlement.
    let op3 = RestoreOperation::with_id(dir.path().to_path_buf(), shared_id.clone());
    let _permit3 = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&op3))
      .expect("op3 admitted");
    restore_gate().release_pre_acceptance(&op3);
    assert!(restore_gate()
      .join_restore_task(Duration::from_secs(1))
      .await
      .expect("join idle"));
    assert!(
      op3.settlement().is_none(),
      "waiter fallback must not wake op3 with op1's settlement (R4)"
    );
  }

  /// A-F1 + G-A2 + G-A4: once a restore handle finishes and releases ownership,
  /// the observer captures BOTH its identity and matching settlement BEFORE
  /// dropping `handle_slot`, so even if Restore B registers AND settles
  /// (overwriting `gate`'s `last_settlement`) before the observer resumes,
  /// Restore A still receives its exact `settled_a` and Restore B is untouched.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn a_f1_observer_captures_completed_handle_identity_before_slot_release() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir_a, worker_a) = fixture("a-f1-op-a").await;
    let (dir_b, worker_b) = fixture("a-f1-op-b").await;
    let gate = RestoreGate::new();

    let op_a = RestoreOperation::with_id(dir_a.path().to_path_buf(), operation_id());
    let settled_a = RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: dir_a.path().join("pre-a.sqlite"),
      checkpoint_warning: None,
    });
    let (release_a_tx, release_a_rx) = tokio::sync::oneshot::channel::<()>();
    {
      let mut slot = gate.handle_slot().try_lock().expect("slot free");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker_a);
      let task_op = Arc::clone(&op_a);
      let task_settlement = settled_a.clone();
      gate
        .spawn_registered_restore(&mut slot, move || {
          tokio::spawn(async move {
            let _permit = task_gate
              .try_acquire(task_worker, task_op)
              .expect("op_a admitted");
            let _ = release_a_rx.await;
            // Release ownership cleanly, then panic before `operation.complete`
            // so the observer takes the `needs_reconcile` path.
            task_gate.settle_and_release(task_settlement);
            panic!("op_a panicked after releasing ownership");
          })
        })
        .expect("op_a registered");
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !gate.is_settlement_owned_by(&op_a) {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Pause `observer` deterministically right after `drop(slot)` so Restore B
    // can register AND settle (overwriting `last_settlement`) before `observer`
    // wakes `op_a` (`G-A2`, `G-A4`).
    let (observer_dropped_slot, resume_observer) = install_post_slot_release_barrier();
    let obs_gate = gate.clone();
    let observer =
      tokio::spawn(async move { obs_gate.join_restore_task(Duration::from_secs(5)).await });
    // Wait deterministically until `observer` holds `handle_slot` so `starter_b`
    // queues behind `observer` instead of racing into `op_a`'s occupied slot.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while gate.handle_slot().try_lock().is_ok() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }

    // Queue Restore B behind `handle_slot`: once `observer` drops `slot`,
    // Restore B claims ownership, settles with a DIFFERENT `settled_b`
    // (replacing `gate`'s `last_settlement`), and completes cleanly.
    let op_b = RestoreOperation::with_id(dir_b.path().to_path_buf(), operation_id());
    let settled_b = RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: dir_b.path().join("pre-b.sqlite"),
      checkpoint_warning: None,
    });
    let b_gate = gate.clone();
    let b_worker = Arc::clone(&worker_b);
    let b_op = Arc::clone(&op_b);
    let b_settlement = settled_b.clone();
    let starter_b = tokio::spawn(async move {
      let mut slot = b_gate.handle_slot().lock().await;
      let inner_gate = b_gate.clone();
      let inner_worker = Arc::clone(&b_worker);
      let inner_op = Arc::clone(&b_op);
      b_gate
        .spawn_registered_restore(&mut slot, move || {
          tokio::spawn(async move {
            let _permit = inner_gate
              .try_acquire(inner_worker, inner_op.clone())
              .expect("op_b admitted");
            inner_gate.settle_and_release(b_settlement.clone());
            inner_op.complete(b_settlement);
          })
        })
        .expect("op_b registered");
    });

    release_a_tx.send(()).expect("release op_a");
    observer_dropped_slot
      .await
      .expect("observer released handle_slot");
    starter_b.await.expect("op_b started");
    // Confirm Restore B finished and overwrote `gate`'s `last_settlement` BEFORE
    // `observer` resumes to complete `op_a`.
    assert_eq!(op_b.wait().await, settled_b);
    assert_eq!(
      gate.phase(),
      GatePhase::Idle {
        last: Some(settled_b.clone())
      }
    );

    resume_observer.send(()).expect("resume observer");
    assert!(observer
      .await
      .expect("observer task")
      .expect("observer join"));

    assert_eq!(op_a.settlement(), Some(settled_a));
    assert_eq!(op_b.settlement(), Some(settled_b.clone()));
    assert!(!worker_b.is_shutdown());
    assert_eq!(
      gate.phase(),
      GatePhase::Idle {
        last: Some(settled_b)
      }
    );

    // Clean up op_b's completed handle.
    let handle = gate.handle_slot().lock().await.take();
    if let Some(handle) = handle {
      let _ = handle.await;
    }
  }

  /// A-F2: when initial worker close returns `closed: false`, the pipeline must
  /// NOT run `prove_original` or `reopen_fenced` while the old worker is still
  /// draining; it returns `NeedsRecovery` directly so settlement enforces close.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn a_f2_unconfirmed_initial_close_returns_needs_recovery_without_reopen() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("a-f2-unconfirmed-close").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    let record = accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease");
    let preserved = unique_pre_restore_path(dir.path(), chrono::Utc::now());
    let (reached_close, proceed_close) = install_before_close_barrier();
    let pipeline_worker = Arc::clone(&worker);
    let pipeline_dir = dir.path().to_path_buf();
    let pipeline_op = Arc::clone(&operation);
    let pipeline = tokio::spawn(async move {
      perform_native_restore_pipeline(
        pipeline_worker,
        pipeline_dir,
        record,
        preserved,
        lease,
        create_console_logger(),
        Arc::new(RealRestoreFileOps),
        Duration::from_millis(30),
        Duration::from_millis(30),
        Some(pipeline_op),
      )
      .await
    });

    // Let pre-close steps (including `verify_page_size_compatibility` via
    // `worker.submit`) complete, then hold the worker thread inside an active
    // job right before step 11 so `close_holding` deterministically sees
    // `closed: false`.
    reached_close.await.expect("pipeline reached step 11");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let held_worker = Arc::clone(&worker);
    let blocker_job = tokio::spawn(async move {
      let _ = held_worker
        .submit(move |_conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          Ok(())
        })
        .await;
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }
    proceed_close.send(()).expect("resume pipeline at step 11");

    let outcome = pipeline.await.expect("pipeline finished");
    assert!(
      matches!(outcome, NativeRestoreOutcome::NeedsRecovery { .. }),
      "unconfirmed initial close must return NeedsRecovery without reopening (A-F2)"
    );
    assert!(worker.is_shutdown());
    assert!(!worker.is_fenced_open());

    release_tx.send(()).expect("release worker job");
    blocker_job.await.expect("blocker done");
    assert!(worker.close(Duration::from_secs(10)).await.closed);
    restore_gate().release_to_idle(None, Some(&operation));
  }

  /// A-F3: a newly arriving `operation.wait()` must stay parked after
  /// `settle_native_outcome` and `settle_and_release` until `operation.complete()`
  /// executes last after backup-lease release.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn a_f3_newly_arriving_waiter_stays_parked_until_complete_runs_last() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("a-f3-waiter-order").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    let lease = backup_gate()
      .lock_after_interrupt(Duration::from_secs(5))
      .await
      .expect("lease");
    let outcome = NativeRestoreOutcome::Failed {
      detail: "pre-close refusal".to_string(),
      reopen_error: None,
      worker_state: JournalWorkerState::Open,
      lease: Some(lease),
    };
    let (effective, lease, _view, settled) =
      settle_native_outcome(&worker, &operation, outcome, Duration::from_secs(10)).await;
    assert!(settled);

    // Before gate publication and lease release, newly arriving `wait()` must park.
    assert!(operation.settlement().is_none());
    {
      let mut waiter = std::pin::pin!(operation.wait());
      poll_once_parked(
        &mut waiter,
        "wait() must not observe settlement before settle_and_release (A-F3)",
      );
    }

    // Even after `settle_and_release` (while `lease` is still held), `wait()` must still park.
    restore_gate().settle_and_release(effective.clone());
    assert!(
      super::super::operation::live_restore_status(Some(operation.id()))
        .is_some_and(|s| s.stage == RestoreStage::Failed),
      "completed status cache still reflects finalized stage"
    );
    {
      let mut waiter = std::pin::pin!(operation.wait());
      poll_once_parked(
        &mut waiter,
        "wait() must not observe settlement before lease drop and complete() (A-F3)",
      );
    }

    // Drop lease and call `complete()` LAST: now `wait()` resolves immediately.
    drop(lease);
    operation.complete(effective.clone());
    assert_eq!(operation.wait().await, effective);
  }

  /// A-F4 + G-A4: `join_restore_task(budget)` enforces one overall deadline
  /// across `handle_slot.lock()`, handle join, and reconciliation.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn a_f4_join_restore_task_enforces_one_overall_budget() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("a-f4-overall-budget").await;
    let gate = RestoreGate::new();

    // 1. Contended `handle_slot` with zero budget returns immediately.
    let held_slot = gate.handle_slot().lock().await;
    assert!(
      !gate
        .join_restore_task(Duration::ZERO)
        .await
        .expect("join result"),
      "contended handle_slot with zero budget must return false immediately (A-F4)"
    );
    drop(held_slot);

    // 2. Budget spent waiting for the handle must be deducted from reconciliation
    //    budget: with a 200ms overall budget and a 150ms handle wait, a single
    //    shared deadline times out around ~200ms (< 300ms), whereas reusing the
    //    full 200ms budget for reconciliation would take >= 350ms (`G-A4`).
    let op = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let blocker = gate.begin_blocking();
    {
      let mut slot = gate.handle_slot().try_lock().expect("slot free");
      let task_gate = gate.clone();
      let task_worker = Arc::clone(&worker);
      let task_op = Arc::clone(&op);
      gate
        .spawn_registered_restore(&mut slot, move || {
          tokio::spawn(async move {
            let _permit = task_gate
              .try_acquire(task_worker, task_op)
              .expect("admitted");
            tokio::time::sleep(Duration::from_millis(150)).await;
            panic!("consume most of budget before reconciliation");
          })
        })
        .expect("registered");
    }

    let start = tokio::time::Instant::now();
    assert!(
      !gate
        .join_restore_task(Duration::from_millis(200))
        .await
        .expect("join result"),
      "blocked reconciliation must time out within remaining overall budget (A-F4)"
    );
    assert!(
      start.elapsed() < Duration::from_millis(300),
      "join + reconciliation exceeded one overall deadline (elapsed: {:?})",
      start.elapsed()
    );

    // Clean up: release blocker and let retry finish cleanly.
    drop(blocker);
    assert!(gate
      .join_restore_task(Duration::from_secs(10))
      .await
      .expect("cleanup retry"));
    assert!(!gate.is_settlement_owned());
  }

  /// G-A1: abnormal blocking-task completion (panic dropping the backup lease)
  /// during a real `native_restore_task` must route through
  /// `reconcile_interrupted_restore`, reacquire the backup lease, confirm
  /// worker closure, and persist/complete durable `NeedsRecovery` settlement.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn g_a1_abnormal_leased_step_reconciles_under_reacquired_lease_to_durable_needs_recovery() {
    struct PanickingMaintenanceOps;
    impl RestoreFileOps for PanickingMaintenanceOps {
      fn exists(&self, path: &Path) -> bool {
        RealRestoreFileOps.exists(path)
      }
      fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        RealRestoreFileOps.rename(from, to)
      }
      fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
        RealRestoreFileOps.copy(from, to)
      }
      fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        RealRestoreFileOps.remove_file(path)
      }
      fn open_maintenance(
        &self,
        _path: &Path,
      ) -> Result<MaintenanceConnection, super::super::file_ops::MaintenanceError> {
        panic!("simulated blocking-step panic dropping backup lease");
      }
    }

    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("g-a1-full-reconcile").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let shutdown_signal = CancellationToken::new();
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();

    let task = tokio::spawn(native_restore_task(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      create_console_logger(),
      shutdown_signal.clone(),
      chrono::Utc::now(),
      Arc::new(PanickingMaintenanceOps),
      Duration::from_secs(10),
      Duration::from_millis(100),
      Arc::clone(&operation),
      reply_tx,
    ));

    let accepted_id = reply_rx
      .await
      .expect("reply channel")
      .expect("durable acceptance succeeded before blocking panic");
    assert_eq!(accepted_id, operation.id());

    // Production task settles through interrupted-restore reconciliation without panicking.
    task.await.expect("native_restore_task settles cleanly");
    let settled = operation.wait().await;
    assert!(
      matches!(settled, RestoreSettlement::NeedsRecovery { .. }),
      "lost-lease abnormal completion must settle as NeedsRecovery: {settled:?}"
    );
    assert!(
      worker.is_shutdown(),
      "reconciliation must confirm worker closure before releasing ownership"
    );
    assert!(
      !restore_gate().is_settlement_owned(),
      "settlement ownership must be released after durable reconciliation"
    );
    assert!(
      shutdown_signal.is_cancelled(),
      "NeedsRecovery reconciliation must signal shutdown"
    );
    assert!(
      backup_gate().wait_idle(Duration::from_secs(5)).await,
      "reacquired backup lease must be released cleanly"
    );

    let persisted = ControlLedger::open_existing(dir.path())
      .expect("open ledger")
      .find(&accepted_id)
      .expect("query ledger")
      .expect("durable record exists");
    assert_eq!(
      persisted.stage,
      LedgerStage::NeedsRecovery,
      "durable NeedsRecovery must be recorded in the control ledger"
    );
  }

  /// G-A3: when an immutable terminal record already exists in the ledger,
  /// `finish_restore_operation_with_lease` adopts the persisted settlement
  /// both for a repeated stage and for a conflicting terminal stage, without
  /// latching `history_unavailable`.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn g_a3_terminal_writer_adopts_existing_persisted_terminal_record() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("g-a3-adopt-existing").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&operation))
      .expect("admitted");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &operation,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("accepted");

    // Persist an authoritative terminal `Failed` record first.
    let first = RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "persisted-authoritative-detail".to_string(),
      reopen_error: None,
    }));
    let mut lease = None;
    let written =
      finish_restore_operation_with_lease(restore_gate(), &operation, first, &mut lease).await;
    assert!(matches!(
      &written,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }))
        if detail == "persisted-authoritative-detail"
    ));

    // 1. Same terminal stage (`Failed`) with different detail -> adopts persisted record.
    let second = RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: "attempted-overwrite-detail".to_string(),
      reopen_error: None,
    }));
    let adopted =
      finish_restore_operation_with_lease(restore_gate(), &operation, second, &mut lease).await;
    assert!(matches!(
      &adopted,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }))
        if detail == "persisted-authoritative-detail"
    ));

    // 2. Conflicting terminal stage (`Succeeded`) -> adopts authoritative
    //    existing `Failed` record rather than returning a write error (`G-A3`).
    let conflicting = RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: dir.path().join("rtwiki.pre-restore-2026.sqlite"),
      checkpoint_warning: None,
    });
    let adopted_conflict =
      finish_restore_operation_with_lease(restore_gate(), &operation, conflicting, &mut lease)
        .await;
    assert!(matches!(
      &adopted_conflict,
      RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }))
        if detail == "persisted-authoritative-detail"
    ));
    assert!(
      !super::super::operation::is_history_unavailable(dir.path()),
      "adopting a conflicting existing terminal record must not latch history_unavailable"
    );
    // Verify the ledger's own process-wide write-failure latch was NOT tripped:
    // subsequent ledger opens and new restore acceptances remain functional.
    ControlLedger::open_existing(dir.path())
      .expect("ledger must remain openable after adopting conflicting terminal record");
    restore_gate().release_to_idle(Some(adopted_conflict), Some(&operation));

    let next_op = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let _next_permit = restore_gate()
      .try_acquire(Arc::clone(&worker), Arc::clone(&next_op))
      .expect("subsequent restore admission succeeds");
    accept_restore_operation(
      restore_gate(),
      &worker,
      dir.path().to_path_buf(),
      &next_op,
      Some("rtwiki-backup-daily".to_string()),
    )
    .await
    .expect("subsequent restore acceptance succeeds without latched ledger failure");
    restore_gate().release_to_idle(None, Some(&next_op));
  }

  /// Central ownership rule: if the terminal-writing blocking task itself
  /// panics and drops the backup lease, `native_restore_task` must NOT settle
  /// without a lease; it routes through `reconcile_interrupted_restore` to
  /// reacquire the lease, confirm worker closure, and settle durably.
  #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
  async fn g_a1_terminal_write_panic_reconciles_under_reacquired_lease() {
    let _guard = NATIVE_TEST_LOCK.lock().await;
    let (dir, worker) = fixture("g-a1-terminal-write-panic").await;
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
    let shutdown_signal = CancellationToken::new();
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();

    super::super::operation::install_terminal_write_hook(|| {
      panic!("simulated terminal-write blocking panic dropping backup lease");
    });

    let task = tokio::spawn(native_restore_task(
      Arc::clone(&worker),
      dir.path().to_path_buf(),
      "rtwiki-backup-daily".to_string(),
      create_console_logger(),
      shutdown_signal.clone(),
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
      Duration::from_secs(10),
      Duration::from_millis(100),
      Arc::clone(&operation),
      reply_tx,
    ));

    let accepted_id = reply_rx
      .await
      .expect("reply channel")
      .expect("durable acceptance succeeded");
    assert_eq!(accepted_id, operation.id());

    task.await.expect("native_restore_task settles cleanly");
    let settled = operation.wait().await;
    assert!(
      matches!(settled, RestoreSettlement::NeedsRecovery { .. }),
      "terminal-write panic must reconcile to durable NeedsRecovery: {settled:?}"
    );
    assert!(worker.is_shutdown());
    assert!(!restore_gate().is_settlement_owned());
    assert!(shutdown_signal.is_cancelled());
    assert!(backup_gate().wait_idle(Duration::from_secs(5)).await);

    let persisted = ControlLedger::open_existing(dir.path())
      .expect("open ledger")
      .find(&accepted_id)
      .expect("query ledger")
      .expect("durable record exists");
    assert_eq!(persisted.stage, LedgerStage::NeedsRecovery);
  }
}
