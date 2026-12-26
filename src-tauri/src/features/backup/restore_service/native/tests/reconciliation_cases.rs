use super::super::*;
use crate::features::backup::restore_service::gate::{GatePhase, RestoreAdmission, RestoreGate};
use crate::features::backup::restore_service::ledger::LedgerStage;
use crate::features::backup::restore_service::operation::reconcile_interrupted_restore;
use crate::features::backup::restore_service::operation::{
  finish_restore_operation_on, RestoreSettlement,
};
use crate::features::backup::restore_service::types::RestoreFailure;

use super::helpers::{fixture, operation_id, poll_once_parked, NATIVE_TEST_LOCK};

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

/// Abnormal recovery reconciliation must request shutdown strictly BEFORE
/// releasing restore ownership (`GatePhase::Idle`) or dropping the backup lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn abnormal_reconciliation_requests_shutdown_before_releasing_ownership() {
  use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
  use crate::features::backup::restore_service::operation::reconcile_interrupted_restore_with_shutdown;

  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("shutdown-before-release").await;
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
  .expect("accepted row persisted");

  let shutdown_intent = Arc::new(ShutdownIntent::new());
  let observed_shutdown_on_idle = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let mut phase_rx = gate.phase_rx();
  let intent_watch = Arc::clone(&shutdown_intent);
  let observed_watch = Arc::clone(&observed_shutdown_on_idle);
  let watcher = tokio::spawn(async move {
    while phase_rx.changed().await.is_ok() {
      if matches!(*phase_rx.borrow(), GatePhase::Idle { .. }) {
        observed_watch.store(
          intent_watch.snapshot().action == Some(ShutdownAction::StopServer),
          std::sync::atomic::Ordering::SeqCst,
        );
        break;
      }
    }
  });

  let settled = reconcile_interrupted_restore_with_shutdown(
    &gate,
    &operation,
    Some(&worker),
    Some(&shutdown_intent),
  )
  .await;
  assert!(matches!(settled, RestoreSettlement::NeedsRecovery { .. }));
  watcher.await.expect("phase watcher");
  assert!(
    observed_shutdown_on_idle.load(std::sync::atomic::Ordering::SeqCst),
    "ShutdownIntent::StopServer must already be requested before GatePhase transitions to Idle"
  );
  assert!(worker.is_shutdown());
  assert!(!gate.is_settlement_owned());
}

/// Coordinator-driven reconciliation (`await_registered_restore_or_cancel` ->
/// `reconcile_captured_restore`) must pass the shared `ShutdownIntent` and
/// request `StopServer` strictly BEFORE releasing restore ownership.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn coordinator_reconciliation_requests_shutdown_before_releasing_ownership() {
  use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
  use crate::features::backup::restore_service::gate::RestoreObserveResult;

  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("coord-reconcile-shutdown-order").await;
  let gate = RestoreGate::new();
  let shutdown_intent = Arc::new(ShutdownIntent::new());
  gate.attach_coordinator_intent(Arc::clone(&shutdown_intent));

  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
  let observed_shutdown_on_idle = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let mut phase_rx = gate.phase_rx();
  let intent_watch = Arc::clone(&shutdown_intent);
  let observed_watch = Arc::clone(&observed_shutdown_on_idle);
  let watcher = tokio::spawn(async move {
    while phase_rx.changed().await.is_ok() {
      if matches!(*phase_rx.borrow(), GatePhase::Idle { .. }) {
        observed_watch.store(
          intent_watch.snapshot().action == Some(ShutdownAction::StopServer),
          std::sync::atomic::Ordering::SeqCst,
        );
        break;
      }
    }
  });

  {
    let mut slot = gate.handle_slot().try_lock().expect("free slot");
    let task_gate = gate.clone();
    let task_worker = Arc::clone(&worker);
    let task_operation = Arc::clone(&operation);
    let task_intent = Arc::clone(&shutdown_intent);
    let data_dir = dir.path().to_path_buf();
    gate
      .spawn_registered_restore(&mut slot, || {
        tokio::spawn(async move {
          let _permit = task_gate
            .try_acquire_with_shutdown(
              Arc::clone(&task_worker),
              Arc::clone(&task_operation),
              task_intent,
            )
            .expect("admitted");
          accept_restore_operation(
            &task_gate,
            &task_worker,
            data_dir,
            &task_operation,
            Some("rtwiki-backup-daily".to_string()),
          )
          .await
          .expect("accepted row persisted");
          panic!("simulated abnormal task death after durable acceptance");
        })
      })
      .expect("registered");
  }

  let observed = gate
    .await_registered_restore_or_cancel(std::future::pending::<()>(), Duration::from_secs(10))
    .await;
  assert_eq!(observed, RestoreObserveResult::Completed);
  watcher.await.expect("phase watcher");
  assert!(
    observed_shutdown_on_idle.load(std::sync::atomic::Ordering::SeqCst),
    "coordinator-driven reconciliation must request StopServer before GatePhase::Idle"
  );
  assert!(worker.is_shutdown());
  assert!(!gate.is_settlement_owned());
  let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
  let record = ledger.find(operation.id()).expect("read").expect("record");
  assert_eq!(record.stage, LedgerStage::NeedsRecovery);
}

/// Cancelling a registered restore task AFTER durable `Failed` is recorded
/// while `DbWorker` is `FencedOpen` and BEFORE `enable_serving()` is called
/// must adopt the durable `Failed` record without a second write, close the
/// fenced worker without ever promoting it, and request shutdown before
/// releasing restore ownership.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn task_cancelled_after_durable_failed_before_worker_promotion_requests_shutdown_and_closes_fence(
) {
  use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
  use crate::features::backup::restore_service::gate::RestoreObserveResult;

  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("cancel-after-durable-failed").await;
  let gate = RestoreGate::new();
  let shutdown_intent = Arc::new(ShutdownIntent::new());
  gate.attach_coordinator_intent(Arc::clone(&shutdown_intent));

  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), operation_id());
  let decided = RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
    detail: "simulated swap failure before worker promotion".to_string(),
    reopen_error: None,
  }));
  let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();

  {
    let mut slot = gate.handle_slot().try_lock().expect("free slot");
    let task_gate = gate.clone();
    let task_worker = Arc::clone(&worker);
    let task_operation = Arc::clone(&operation);
    let task_intent = Arc::clone(&shutdown_intent);
    let task_decided = decided.clone();
    let data_dir = dir.path().to_path_buf();
    gate
      .spawn_registered_restore(&mut slot, || {
        tokio::spawn(async move {
          let _permit = task_gate
            .try_acquire_with_shutdown(
              Arc::clone(&task_worker),
              Arc::clone(&task_operation),
              task_intent,
            )
            .expect("admitted");
          accept_restore_operation(
            &task_gate,
            &task_worker,
            data_dir,
            &task_operation,
            Some("rtwiki-backup-daily".to_string()),
          )
          .await
          .expect("accepted row persisted");
          assert!(task_worker.close(Duration::from_secs(10)).await.closed);
          task_worker
            .reopen_fenced(Duration::from_secs(10))
            .await
            .expect("fenced reopen");
          assert!(task_worker.is_fenced_open());
          let effective =
            finish_restore_operation_on(&task_gate, &task_operation, task_decided.clone()).await;
          assert_eq!(effective, task_decided);
          let _ = ready_tx.send(());
          // Parked strictly before `DbWorker::enable_serving()` would run.
          std::future::pending::<()>().await;
        })
      })
      .expect("registered");
  }

  tokio::time::timeout(Duration::from_secs(10), ready_rx)
    .await
    .expect("task reached post-durable-Failed pre-promotion window")
    .expect("ready signal");

  let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
  let before = ledger
    .find(operation.id())
    .expect("read")
    .expect("durable Failed record")
    .clone();
  assert_eq!(before.stage, LedgerStage::Failed);
  drop(ledger);

  let observed_shutdown_on_idle = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let mut phase_rx = gate.phase_rx();
  let intent_watch = Arc::clone(&shutdown_intent);
  let observed_watch = Arc::clone(&observed_shutdown_on_idle);
  let watcher = tokio::spawn(async move {
    while phase_rx.changed().await.is_ok() {
      if matches!(*phase_rx.borrow(), GatePhase::Idle { .. }) {
        observed_watch.store(
          intent_watch.snapshot().action == Some(ShutdownAction::StopServer),
          std::sync::atomic::Ordering::SeqCst,
        );
        break;
      }
    }
  });

  // Cancel the registered task in the exact window before `enable_serving()`.
  {
    let slot = gate.handle_slot().lock().await;
    slot.as_ref().expect("registered restore handle").abort();
  }

  let observed = gate
    .await_registered_restore_or_cancel(std::future::pending::<()>(), Duration::from_secs(10))
    .await;
  assert_eq!(observed, RestoreObserveResult::Completed);
  watcher.await.expect("phase watcher");
  assert!(
    observed_shutdown_on_idle.load(std::sync::atomic::Ordering::SeqCst),
    "reconciliation after post-Failed cancellation must request StopServer before GatePhase::Idle"
  );
  assert!(!worker.is_fenced_open(), "fenced worker closed cleanly");
  assert!(worker.is_shutdown(), "worker never promoted to serving");
  assert!(matches!(
    worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
      .await,
    Err(crate::core::error::CoreError::WorkerShutdown)
  ));
  assert_eq!(operation.wait().await, decided);
  assert!(!gate.is_settlement_owned());

  let ledger = ControlLedger::open_existing(dir.path()).expect("ledger opens");
  let after = ledger
    .find(operation.id())
    .expect("read")
    .expect("durable Failed record")
    .clone();
  assert_eq!(after.stage, LedgerStage::Failed);
  assert_eq!(
    after.updated_at, before.updated_at,
    "reconciliation must adopt durable Failed without a second write"
  );
}
