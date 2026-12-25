//! The native, transactional restore pipeline (plan Ãƒâ€šÃ‚Â§8, ADR-061).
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

mod backup_io;
mod maintenance;
mod pipeline;
mod settlement;

pub(super) use backup_io::restore_into_destination_file;
pub(crate) use settlement::native_restore_task;
#[cfg(test)]
pub use settlement::spawn_native_restore_for_operation;

#[cfg(test)]
use super::super::backup_gate;
use super::file_ops::{RealRestoreFileOps, RestoreFileOps};
use super::gate::restore_gate;
use super::generation::{read_generation_file, GenerationState};
#[cfg(test)]
use super::ledger::ControlLedger;
#[cfg(test)]
use super::operation::BeginRestoreError;
#[cfg(test)]
use super::operation::{accept_restore_operation, accept_restore_operation_with_lease};
use super::operation::{JournalWorkerState, RestoreOperation, RestoreSettlement};
#[cfg(test)]
use super::types::unique_pre_restore_path;
use super::types::{default_restore_deadline, RestoreFailure, RestoreOutcome};
use crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
#[cfg(test)]
use crate::core::remaining_until;
use crate::core::shutdown_intent::ShutdownIntent;
use crate::features::backup::BackupGuard;
#[cfg(test)]
use pipeline::{perform_native_restore_pipeline, read_original_generation};
#[cfg(test)]
use settlement::settle_native_outcome;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
#[cfg(test)]
use tokio::time::Instant;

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
pub(super) async fn leased_step<T, F>(lease: &mut Option<BackupGuard>, work: F) -> Result<T, String>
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
  let planned_preserved_filename = unique_pre_restore_path(&data_dir, now)
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  let mut lease = Some(lease);
  let record = match accept_restore_operation_with_lease(
    restore_gate(),
    &worker,
    data_dir.clone(),
    &operation,
    Some(filename),
    planned_preserved_filename,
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
  let outcome = perform_native_restore_pipeline(
    Arc::clone(&worker),
    data_dir,
    record,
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

/// A read of the live database's generation used by tests and the pipeline's
/// callers.
pub fn live_generation(path: &Path) -> GenerationState {
  read_generation_file(path)
}

/// Spawns one gate-registered native restore task using the real filesystem
/// and the default deadline.
pub fn spawn_native_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_intent: Arc<ShutdownIntent>,
  now: chrono::DateTime<chrono::Utc>,
) -> Arc<RestoreOperation> {
  spawn_native_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    shutdown_intent,
    now,
    Arc::new(RealRestoreFileOps),
    default_restore_deadline(),
  )
}

/// Spawns one gate-registered native restore task (`native_restore_task`) and
/// returns its observable [`RestoreOperation`].
#[allow(clippy::too_many_arguments)]
pub fn spawn_native_restore_with(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  shutdown_intent: Arc<ShutdownIntent>,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> Arc<RestoreOperation> {
  let op_id = uuid::Uuid::new_v4().to_string();
  let operation = RestoreOperation::with_id(data_dir.clone(), op_id);
  let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
  let registered = restore_gate()
    .handle_slot()
    .try_lock()
    .ok()
    .and_then(|mut slot| {
      restore_gate()
        .spawn_registered_restore(&mut slot, || {
          tokio::spawn(native_restore_task(
            worker,
            data_dir,
            filename,
            logger,
            shutdown_intent,
            now,
            ops,
            deadline,
            Duration::from_millis(RESTORE_BACKUP_RETRY_BUDGET_MS),
            Arc::clone(&operation),
            reply_tx,
          ))
        })
        .ok()
    })
    .is_some();
  if !registered {
    operation.complete(RestoreSettlement::Finished(RestoreOutcome::Err(
      RestoreFailure::AdmissionClosed,
    )));
  }
  operation
}

/// Runs one native restore to completion with the real filesystem and default
/// deadline, joining the registered task before returning.
pub async fn run_native_restore(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
) -> RestoreSettlement {
  run_native_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    now,
    Arc::new(RealRestoreFileOps),
    default_restore_deadline(),
  )
  .await
}

/// Runs one native restore to completion with custom [`RestoreFileOps`] and
/// deadline, joining the registered task before returning.
#[allow(clippy::too_many_arguments)]
pub async fn run_native_restore_with(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  filename: String,
  logger: SharedLogger,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
) -> RestoreSettlement {
  let operation = spawn_native_restore_with(
    worker,
    data_dir,
    filename,
    logger,
    Arc::new(ShutdownIntent::new()),
    now,
    ops,
    deadline,
  );
  let settlement = operation.wait().await;
  let _ = restore_gate()
    .join_restore_task(Duration::from_secs(5))
    .await;
  settlement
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
  shutdown_intent: Arc<crate::core::shutdown_intent::ShutdownIntent>,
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
          shutdown_intent,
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
mod tests;
