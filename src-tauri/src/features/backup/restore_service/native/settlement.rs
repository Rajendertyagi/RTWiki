use super::super::super::backup_gate;
use super::super::file_ops::RestoreFileOps;
use super::super::gate::{restore_gate, RestoreAdmission};
use super::super::operation::{
  accept_restore_operation_with_lease, finish_restore_operation_with_lease,
  reconcile_interrupted_restore_with_shutdown, BeginRestoreError, JournalWorkerState,
  RestoreOperation, RestoreSettlement, RestoreStage,
};
use super::super::types::{
  unique_pre_restore_path, RestoreFailure, RestoreOutcome, RESTORE_FENCED_CLOSE_DEADLINE,
};
use super::pipeline::perform_native_restore_pipeline;
use super::NativeRestoreOutcome;
use crate::core::db::DbWorker;
use crate::core::logging::SharedLogger;
use crate::core::remaining_until;
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::features::backup::BackupGuard;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Steps 17-19 settlement for an outcome from the pipeline: calls the single
/// terminal writer `finish_restore_operation`, promotes a `FencedOpen` worker
/// ONLY after durable `Failed` persistence (or closes it from `FencedOpen`
/// without promoting on write failure), fences and closes the worker on every
/// `NeedsRecovery` path (`R1`), and returns `(effective, lease, test_view, settled)`.
/// When `settled` is `false` (closure unconfirmed), the caller MUST retain
/// gate ownership via `mark_reconcile_pending` instead of publishing.
pub(super) async fn settle_native_outcome(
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
  shutdown_intent: Arc<ShutdownIntent>,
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
    shutdown_intent,
    now,
    ops,
    deadline,
    Duration::from_millis(crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS),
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
  shutdown_intent: Arc<ShutdownIntent>,
  now: chrono::DateTime<chrono::Utc>,
  ops: Arc<dyn RestoreFileOps>,
  deadline: Duration,
  retry_budget: Duration,
  operation: Arc<RestoreOperation>,
  reply_tx: tokio::sync::oneshot::Sender<Result<String, BeginRestoreError>>,
) {
  // 1. First action: synchronous, non-blocking admission claim. Ownership
  //    survives unwind/cancel (RestoreGuard::Drop never clears it).
  let _permit = match restore_gate().try_acquire_with_shutdown(
    Arc::clone(&worker),
    Arc::clone(&operation),
    Arc::clone(&shutdown_intent),
  ) {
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

  // 3. Durable acceptance generates and persists the planned preservation
  //    target alongside `O` before HTTP 202 (lease moves into the blocking
  //    closures so async abort cannot release it mid-`record_accepted`, `S-2`).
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
    Err(err @ BeginRestoreError::AcceptanceUnknown { .. }) => {
      // Abnormal blocking-task completion during `record_accepted` leaves
      // durability uncertain (`G-A1`): do NOT release settlement ownership or
      // treat as a definite refusal; route through the four-case ledger
      // reconciliation after dropping any remaining lease handle.
      let _ = reply_tx.send(Err(err));
      drop(lease);
      let _ = reconcile_interrupted_restore_with_shutdown(
        restore_gate(),
        &operation,
        Some(&worker),
        Some(&shutdown_intent),
      )
      .await;
      if restore_gate().is_settlement_owned_by(&operation) {
        restore_gate().mark_reconcile_pending(&operation);
        shutdown_intent.request(ShutdownAction::StopServer);
      }
      return;
    }
    Err(err) => {
      refuse_pre_acceptance(&operation, reply_tx, err);
      return;
    }
  };
  let operation_id = record.operation_id.clone();
  // 4. 202 only after durable acceptance. A client disconnect drops only rx.
  let _ = reply_tx.send(Ok(operation_id.clone()));

  // 5. Steps 8-16 inline: the pipeline derives `pre_restore` exclusively from
  //    `record.planned_preserved_filename` and returns one outcome carrying the lease.
  operation.note_local(RestoreStage::Validating);
  let outcome = perform_native_restore_pipeline(
    Arc::clone(&worker),
    data_dir,
    record,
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
    reconcile_lost_lease_settlement(&worker, &operation, &logger, &shutdown_intent).await;
    return;
  }

  let (effective, lease, _view, settled) =
    settle_native_outcome(&worker, &operation, outcome, deadline).await;
  if lease.is_none() {
    reconcile_lost_lease_settlement(&worker, &operation, &logger, &shutdown_intent).await;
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
    shutdown_intent.request(ShutdownAction::StopServer);
    drop(lease);
    return;
  }
  // Request shutdown strictly BEFORE releasing restore ownership or the backup
  // lease so no new backup can be admitted in the gap.
  if !matches!(
    effective,
    RestoreSettlement::Finished(RestoreOutcome::Err(_))
  ) || worker.is_shutdown()
  {
    shutdown_intent.request(ShutdownAction::StopServer);
  }
  restore_gate().settle_and_release(effective.clone());
  drop(lease);
  operation.complete(effective);
}

/// Routes any abnormal lost-lease completion (pipeline, terminal write, or
/// worker close) through the single existing interrupted-restore reconciliation.
async fn reconcile_lost_lease_settlement(
  worker: &Arc<DbWorker>,
  operation: &Arc<RestoreOperation>,
  logger: &SharedLogger,
  shutdown_intent: &Arc<ShutdownIntent>,
) {
  let effective = reconcile_interrupted_restore_with_shutdown(
    restore_gate(),
    operation,
    Some(worker),
    Some(shutdown_intent),
  )
  .await;
  if matches!(effective, RestoreSettlement::NeedsRecovery { .. }) {
    logger.error(
      "Restore needs recovery",
      &[("event", json!("restore_needs_recovery"))],
    );
  }
  if restore_gate().is_settlement_owned_by(operation) {
    restore_gate().mark_reconcile_pending(operation);
    shutdown_intent.request(ShutdownAction::StopServer);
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
