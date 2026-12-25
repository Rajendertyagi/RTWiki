use super::super::settlement::settle_native_outcome;
use super::super::*;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::file_ops::RealRestoreFileOps;
use crate::features::backup::restore_service::gate::{GatePhase, RestoreGate};
use crate::features::backup::restore_service::ledger::LedgerStage;
use crate::features::backup::restore_service::operation::{JournalWorkerState, RestoreSettlement};
use crate::features::backup::restore_service::types::RestoreFailure;

use super::helpers::{fixture, operation_id, poll_once_parked, NATIVE_TEST_LOCK};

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
    Arc::new(crate::core::shutdown_intent::ShutdownIntent::new()),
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
