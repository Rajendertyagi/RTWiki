use super::super::settlement::settle_native_outcome;
use super::super::*;
use crate::features::backup::restore_service::gate::{GatePhase, RestoreGate};
use crate::features::backup::restore_service::ledger::LedgerStage;
use crate::features::backup::restore_service::operation::{
  finish_restore_operation_with_lease, reconcile_interrupted_restore,
};
use crate::features::backup::restore_service::operation::{
  install_terminal_write_hook, JournalWorkerState, RestoreSettlement,
};
use crate::features::backup::restore_service::types::RestoreFailure;

use super::helpers::{fixture, operation_id, poll_once_parked, NATIVE_TEST_LOCK};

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
