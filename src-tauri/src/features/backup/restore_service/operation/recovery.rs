use super::super::gate::RestoreGate;
use super::super::ledger::{ControlLedger, LedgerStage, RestoreOperationRecord};
use super::super::types::{RestoreFailure, RestoreOutcome, RESTORE_FENCED_CLOSE_DEADLINE};
use super::lifecycle::{finish_restore_operation_with_lease, settlement_from_terminal_record};
use super::registry::disable_restores;
use super::state::{RestoreOperation, RestoreSettlement};
use crate::core::db::DbWorker;
use crate::core::shutdown_intent::ShutdownIntent;
use crate::features::backup::{backup_gate, BackupGuard};
use std::sync::Arc;

pub async fn reconcile_interrupted_restore(
  gate: &RestoreGate,
  operation: &Arc<RestoreOperation>,
  worker: Option<&Arc<DbWorker>>,
) -> RestoreSettlement {
  reconcile_interrupted_restore_with_shutdown(gate, operation, worker, None).await
}

/// Requests `StopServer` before releasing restore ownership or the backup lease
/// whenever the settled outcome or a closed worker requires shutdown.
fn request_shutdown_before_release(
  shutdown_intent: Option<&Arc<ShutdownIntent>>,
  operation_id: &str,
  worker: Option<&Arc<DbWorker>>,
  effective: &RestoreSettlement,
) {
  let needs_shutdown = !matches!(
    effective,
    RestoreSettlement::Finished(RestoreOutcome::Err(_))
  ) || worker.is_some_and(|w| w.is_shutdown());
  if needs_shutdown {
    if let Some(intent) = shutdown_intent {
      intent.request_stop_for_restore(operation_id);
    }
  }
}

pub(crate) async fn reconcile_interrupted_restore_with_shutdown(
  gate: &RestoreGate,
  operation: &Arc<RestoreOperation>,
  worker: Option<&Arc<DbWorker>>,
  shutdown_intent: Option<&Arc<ShutdownIntent>>,
) -> RestoreSettlement {
  // Serialize concurrent reconcilers; RAII guard releases on cancel so a
  // timed-out attempt can never strand the lock. Revalidate ownership after
  // acquiring the mutex and again after waiting for blocking work (`R2`) so a
  // stale reconciler can never affect a newer restore operation.
  let _reconcile_guard = gate.reconcile_mutex().lock().await;
  if !gate.is_settlement_owned_by(operation) {
    return operation
      .settlement()
      .unwrap_or(RestoreSettlement::Finished(RestoreOutcome::Err(
        RestoreFailure::AdmissionClosed,
      )));
  }
  gate.wait_blocking_idle().await;
  if !gate.is_settlement_owned_by(operation) {
    return operation
      .settlement()
      .unwrap_or(RestoreSettlement::Finished(RestoreOutcome::Err(
        RestoreFailure::AdmissionClosed,
      )));
  }

  let gate_end = tokio::time::Instant::now() + RESTORE_FENCED_CLOSE_DEADLINE;
  let owners_idle = backup_gate()
    .wait_owners_idle(gate_end.saturating_duration_since(tokio::time::Instant::now()))
    .await;
  let acquired_lease = if owners_idle {
    backup_gate()
      .lock_after_interrupt(gate_end.saturating_duration_since(tokio::time::Instant::now()))
      .await
  } else {
    None
  };
  let vacuum_idle = if acquired_lease.is_some() {
    backup_gate()
      .wait_vacuum_idle(gate_end.saturating_duration_since(tokio::time::Instant::now()))
      .await
  } else {
    false
  };
  let (Some(acquired_lease), true) = (acquired_lease, vacuum_idle) else {
    // Conflicting backup still owns work or holds the lease: keep
    // `settlement_owned = true` so shutdown stays pending and retries
    // reconciliation (`C2`).
    return RestoreSettlement::NeedsRecovery {
      detail: "the backup lease could not be acquired during restore reconciliation".to_string(),
    };
  };
  let mut lease = Some(acquired_lease);

  let data_dir = operation.data_dir.clone();
  let operation_id = operation.id().to_string();
  let read_dir = data_dir.clone();
  let held = lease.take();
  let blocking = gate.begin_blocking();
  let ledger_read = tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    let res = ControlLedger::open_existing(&read_dir).and_then(|ledger| ledger.find(&operation_id));
    (res, held)
  })
  .await;
  let ledger_read: Result<Option<RestoreOperationRecord>, String> = match ledger_read {
    Ok((Ok(found), held)) => {
      lease = held;
      Ok(found)
    }
    Ok((Err(detail), held)) => {
      lease = held;
      Err(detail)
    }
    Err(join) => {
      // Abnormal blocking-task completion dropped the backup lease: never
      // close or release settlement ownership without confirmed lease
      // ownership; keep `settlement_owned = true` for retry.
      return RestoreSettlement::NeedsRecovery {
        detail: format!("the ledger reconciliation read task failed: {join}"),
      };
    }
  };

  match ledger_read {
    Err(detail) => {
      // Case (4): unreadable ledger -> fence & verify worker closure (`H1`),
      // latch history_unavailable, write nothing.
      disable_restores(&data_dir, detail.clone());
      let effective = RestoreSettlement::NeedsRecovery { detail };
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return effective;
        }
      }
      request_shutdown_before_release(shutdown_intent, operation.id(), worker, &effective);
      gate.release_to_idle(Some(effective.clone()), Some(operation));
      drop(lease);
      operation.complete(effective.clone());
      effective
    }
    Ok(Some(record)) if record.restored_generation != operation.target_generation() => {
      // `H2`: ledger row belongs to a different (earlier) attempt with the
      // same request `operation_id`. Treat THIS attempt as never accepted:
      // never adopt or mutate the earlier attempt's durable record.
      let cancelled =
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed));
      request_shutdown_before_release(shutdown_intent, operation.id(), worker, &cancelled);
      gate.release_to_idle(None, Some(operation));
      drop(lease);
      operation.complete(cancelled.clone());
      cancelled
    }
    Ok(Some(record)) if record.stage.is_settled() || record.stage == LedgerStage::NeedsRecovery => {
      // Case (2): existing terminal record for THIS attempt -> adopt without writing.
      let settlement = settlement_from_terminal_record(&data_dir, &record);
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return settlement;
        }
      }
      request_shutdown_before_release(shutdown_intent, operation.id(), worker, &settlement);
      gate.release_to_idle(Some(settlement.clone()), Some(operation));
      drop(lease);
      operation.complete(settlement.clone());
      settlement
    }
    Ok(Some(_)) => {
      // Case (3): accepted unresolved record for THIS attempt -> fence & verify
      // worker closure (`H1`), then write NeedsRecovery once under lease (`C2`).
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return RestoreSettlement::NeedsRecovery {
            detail: "the database worker did not confirm closure during restore reconciliation"
              .to_string(),
          };
        }
      }
      let decided = RestoreSettlement::NeedsRecovery {
        detail: "the restore task ended before recording a settlement; needs_recovery was recorded"
          .to_string(),
      };
      let effective =
        finish_restore_operation_with_lease(gate, operation, decided, &mut lease).await;
      if lease.is_none() {
        // Terminal-write blocking task panicked and dropped the backup lease:
        // keep `settlement_owned = true` so reconciliation retries under a
        // reacquired lease rather than releasing ownership without one.
        return effective;
      }
      request_shutdown_before_release(shutdown_intent, operation.id(), worker, &effective);
      gate.release_to_idle(Some(effective.clone()), Some(operation));
      drop(lease);
      operation.complete(effective.clone());
      effective
    }
    Ok(None) => {
      // Case (1): missing `accepted` record -> no terminal write, preserve
      // prior `last` on the gate atomically, complete waiters locally as cancelled.
      let cancelled =
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed));
      request_shutdown_before_release(shutdown_intent, operation.id(), worker, &cancelled);
      gate.release_to_idle(None, Some(operation));
      drop(lease);
      operation.complete(cancelled.clone());
      cancelled
    }
  }
}

/// Immediately fences database admissions (`begin_shutdown`) and performs a
/// verified bounded close through `DbWorker::close_holding` (`H1`, `M1`, `C2`),
/// returning `true` only when `CloseResult.closed` is confirmed.
async fn close_worker_for_recovery(
  gate: &RestoreGate,
  worker: &Arc<DbWorker>,
  lease: &mut Option<BackupGuard>,
) -> bool {
  if lease.is_none() {
    return false;
  }
  worker.begin_shutdown();
  let blocking = gate.begin_blocking();
  let held = lease.take();
  let (close, returned) = worker
    .close_holding(RESTORE_FENCED_CLOSE_DEADLINE, (blocking, held))
    .await;
  if let Some((_blocking, held)) = returned {
    *lease = held;
  }
  close.closed && lease.is_some()
}
