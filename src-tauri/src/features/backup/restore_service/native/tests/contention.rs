use super::super::pipeline::{install_before_close_barrier, perform_native_restore_pipeline};
use super::super::settlement::settle_native_outcome;
use super::super::*;
use crate::core::logging::create_console_logger;
use crate::features::backup::backup_service::run_backup as run_slot_backup;
use crate::features::backup::restore_service::file_ops::{
  MaintenanceConnection, RealRestoreFileOps, RestoreFileOps,
};
use crate::features::backup::restore_service::gate::{
  install_post_slot_release_barrier, GatePhase, RestoreGate,
};
use crate::features::backup::restore_service::ledger::LedgerStage;
use crate::features::backup::restore_service::operation::{
  finish_restore_operation_with_lease, reconcile_interrupted_restore,
};
use crate::features::backup::restore_service::operation::{
  JournalWorkerState, RestoreSettlement, RestoreStage,
};
use crate::features::backup::restore_service::types::RestoreFailure;

use super::helpers::{fixture, operation_id, poll_once_parked, NATIVE_TEST_LOCK};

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
async fn r4_unaccepted_duplicate_id_neither_wakes_with_prior_settlement_nor_shadows_status_cache() {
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
  let _ = crate::features::backup::restore_service::operation::finish_restore_operation(
    &op1,
    settled1.clone(),
  )
  .await;
  restore_gate().settle_and_release(settled1.clone());
  op1.complete(settled1);

  let cached_before =
    crate::features::backup::restore_service::operation::live_restore_status(Some(&shared_id))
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
  let cached_after =
    crate::features::backup::restore_service::operation::live_restore_status(Some(&shared_id))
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
    crate::features::backup::restore_service::operation::live_restore_status(Some(operation.id()))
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
    ) -> Result<
      MaintenanceConnection,
      crate::features::backup::restore_service::file_ops::MaintenanceError,
    > {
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
    finish_restore_operation_with_lease(restore_gate(), &operation, conflicting, &mut lease).await;
  assert!(matches!(
    &adopted_conflict,
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }))
      if detail == "persisted-authoritative-detail"
  ));
  assert!(
    !crate::features::backup::restore_service::operation::is_history_unavailable(dir.path()),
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

  crate::features::backup::restore_service::operation::install_terminal_write_hook(|| {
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
