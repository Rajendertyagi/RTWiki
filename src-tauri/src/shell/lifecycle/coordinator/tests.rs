use super::super::types::{
  Lifecycle, LifecycleOptions, ListenerStopResult, PendingReason, ShutdownExitClass, ShutdownState,
  ShutdownWait, StartupOutcome, StartupRecoveryGate,
};
use crate::core::db::DbWorker;
use crate::core::logging::create_console_logger;
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::features::backup::{BackupGate, RestoreGate};
use crate::shell::markers;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn temp_dir(label: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-coord-test-{label}-{}",
    uuid::Uuid::new_v4()
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("create temp dir");
  dir
}

async fn start_worker(dir: &std::path::Path) -> Arc<DbWorker> {
  Arc::new(
    DbWorker::start(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .await
    .expect("worker starts"),
  )
}

async fn start_lifecycle(options: LifecycleOptions) -> Lifecycle {
  match Lifecycle::start(options).await.expect("lifecycle starts") {
    StartupOutcome::Started { lifecycle, .. } => *lifecycle,
    StartupOutcome::ExistingInstance { url } => panic!("unexpected existing instance {url}"),
  }
}

/// Pre-C3 gate (1): `Pending(StartupRecovery)` holds with no deadline, never
/// closes DB/listener/marker, and resumes automatically on `recovery.end()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_recovery_holds_pending_without_deadline_and_auto_resumes() {
  let dir = temp_dir("startup-recovery");
  let worker = start_worker(&dir).await;
  let recovery = Arc::new(StartupRecoveryGate::new());
  recovery.begin();

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  opts.startup_recovery = Some(Arc::clone(&recovery));
  let lifecycle = start_lifecycle(opts).await;
  assert!(markers::create_clean_exit_marker(&dir));

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(80))
    .await;
  assert_eq!(wait, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::StartupRecovery)
  );
  assert!(!worker.is_shutdown(), "DB must remain open during recovery");
  assert!(
    markers::previous_run_was_unclean(&dir),
    "marker must remain untouched during recovery"
  );

  // Ending recovery resumes automatically with no second request.
  recovery.end();
  let settled = lifecycle
    .wait_for_finished(ShutdownAction::Quit, 1, Duration::from_secs(5))
    .await;
  assert!(
    matches!(
      settled,
      ShutdownWait::Finished(ref o)
        if o.action == ShutdownAction::Quit && o.exit_class == ShutdownExitClass::Clean
    ),
    "coordinator must resume and finish cleanly: {settled:?}"
  );
  assert!(worker.is_shutdown());
  assert!(!markers::previous_run_was_unclean(&dir));
  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-H3` & `GC-H6`: `Finished(StopServer)` settles all owned resources once,
/// keeps logger open, rejects stale outcome for a later `Quit` waiter, and
/// upgrades `StopServer -> Quit` delta-only without repeating teardown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_server_then_quit_is_sequence_matched_and_delta_only() {
  let dir = temp_dir("stop-then-quit");
  let worker = start_worker(&dir).await;
  let stop_calls = Arc::new(AtomicUsize::new(0));

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  let calls = Arc::clone(&stop_calls);
  opts.stop_accepting = Some(Arc::new(move || {
    let calls = Arc::clone(&calls);
    Box::pin(async move {
      calls.fetch_add(1, Ordering::SeqCst);
      ListenerStopResult::ok()
    })
  }));
  let lifecycle = start_lifecycle(opts).await;
  lifecycle.mark_listener_ready();

  let stopped = lifecycle
    .request_shutdown(ShutdownAction::StopServer, Duration::from_secs(5))
    .await;
  let ShutdownWait::Finished(stop_outcome) = stopped else {
    panic!("expected StopServer finish: {stopped:?}");
  };
  assert_eq!(stop_outcome.action, ShutdownAction::StopServer);
  assert_eq!(stop_outcome.exit_class, ShutdownExitClass::Clean);
  assert!(!lifecycle.has_owned_work());
  assert!(worker.is_shutdown());
  assert_eq!(stop_calls.load(Ordering::SeqCst), 1);

  // A waiter for `Quit` before `Quit` is requested must NOT receive the stale
  // `StopServer` outcome (`GC-H3`).
  assert_eq!(
    lifecycle
      .wait_for_finished(
        ShutdownAction::Quit,
        stop_outcome.handled_sequence + 1,
        Duration::from_millis(30)
      )
      .await,
    ShutdownWait::TimedOut
  );

  // Upgrading to `Quit` completes delta-only without re-running `stop_accepting`.
  let quit = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  let ShutdownWait::Finished(quit_outcome) = quit else {
    panic!("expected Quit finish: {quit:?}");
  };
  assert_eq!(quit_outcome.action, ShutdownAction::Quit);
  assert!(quit_outcome.handled_sequence > stop_outcome.handled_sequence);
  assert!(lifecycle.shutdown_intent().is_exit_committed());
  assert_eq!(
    stop_calls.load(Ordering::SeqCst),
    1,
    "delta-only Quit upgrade must not repeat listener teardown"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-M1`: a listener serve error produces `ShutdownExitClass::Recoverable`
/// and preserves the clean-exit marker while still settling the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listener_error_settles_database_and_finishes_recoverable() {
  let dir = temp_dir("listener-err");
  let worker = start_worker(&dir).await;
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  opts.stop_accepting = Some(Arc::new(|| {
    Box::pin(async { ListenerStopResult::failed("axum serve failed") })
  }));
  let lifecycle = start_lifecycle(opts).await;
  assert!(markers::create_clean_exit_marker(&dir));

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  let ShutdownWait::Finished(outcome) = wait else {
    panic!("expected Finished: {wait:?}");
  };
  assert_eq!(outcome.exit_class, ShutdownExitClass::Recoverable);
  assert!(
    worker.is_shutdown(),
    "DB must still settle on listener error"
  );
  assert!(
    markers::previous_run_was_unclean(&dir),
    "clean-exit marker must be preserved on Recoverable exit"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-H4`: a shutdown intent recorded BEFORE `Lifecycle::start` closes
/// restore and backup admission immediately and skips starting the schedule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prior_shutdown_intent_closes_admission_and_skips_schedule() {
  let dir = temp_dir("prior-intent");
  let worker = start_worker(&dir).await;
  let intent = Arc::new(ShutdownIntent::new());
  intent.request(ShutdownAction::Quit);

  let rg = RestoreGate::new();
  let bg = BackupGate::with_restore_gate(rg.clone());
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(bg.clone());
  opts.shutdown_intent = Some(Arc::clone(&intent));
  let lifecycle = start_lifecycle(opts).await;

  assert!(!lifecycle.schedule_is_running());
  assert!(bg.is_closed());
  assert_eq!(
    rg.admission(),
    crate::features::backup::RestoreAdmission::Stopped
  );
  let settled = lifecycle
    .wait_for_finished(ShutdownAction::Quit, 1, Duration::from_secs(5))
    .await;
  assert!(matches!(settled, ShutdownWait::Finished(_)), "{settled:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// Pre-C3 gate (2): a detached `DbWorker` keeps the coordinator in
/// `Pending(DbWorkerDetached)` until the worker thread exits and notifies
/// `lifecycle_changed`, then finishes cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_db_worker_wakes_pending_coordinator_on_exit() {
  let dir = temp_dir("detached-coord");
  let worker = start_worker(&dir).await;
  let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

  let held = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  entered_rx
    .recv_timeout(Duration::from_secs(5))
    .expect("held job entered worker");

  // Pre-detach the worker so the coordinator enters `Pending(DbWorkerDetached)`.
  let pre_close = worker.close(Duration::from_millis(10)).await;
  assert!(!pre_close.closed);

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  let lifecycle = start_lifecycle(opts).await;

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(80))
    .await;
  assert_eq!(wait, ShutdownWait::TimedOut);

  // Release the held job: worker thread drops conn and wakes the coordinator.
  release_tx.send(()).expect("release held job");
  let _ = held.await;

  let settled = lifecycle
    .wait_for_finished(ShutdownAction::Quit, 1, Duration::from_secs(5))
    .await;
  assert!(
    matches!(
      settled,
      ShutdownWait::Finished(ref o)
        if o.action == ShutdownAction::Quit
          && o.exit_class == ShutdownExitClass::Clean
          && o.full_save_ok == Some(true)
    ),
    "detached worker exit must wake coordinator and settle cleanly: {settled:?}"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-C1`: `enter_startup_settling` publishes `Pending(StartupSettling)` before
/// draining owned resources to `Finished`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_settling_publishes_pending_reason_before_finish() {
  let dir = temp_dir("startup-settling");
  let worker = start_worker(&dir).await;
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  let lifecycle = start_lifecycle(opts).await;

  lifecycle.enter_startup_settling();
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::StartupSettling)
  );

  let settled = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  assert!(matches!(settled, ShutdownWait::Finished(_)), "{settled:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-H4`: once shutdown claims marker ownership and clears the clean-exit
/// marker, a late `mark_listener_ready()` call cannot recreate it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mark_listener_ready_cannot_recreate_marker_after_shutdown() {
  let dir = temp_dir("marker-race");
  let worker = start_worker(&dir).await;
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(RestoreGate::new());
  let lifecycle = start_lifecycle(opts).await;
  assert!(lifecycle.mark_listener_ready());
  assert!(markers::previous_run_was_unclean(&dir));

  let settled = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  assert!(matches!(settled, ShutdownWait::Finished(_)), "{settled:?}");
  assert!(!markers::previous_run_was_unclean(&dir));

  // A late readiness call after shutdown must be a strict no-op.
  assert!(!lifecycle.mark_listener_ready());
  assert!(
    !markers::previous_run_was_unclean(&dir),
    "late mark_listener_ready must never recreate the clean-exit marker"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// Locks the backup-shutdown ordering invariant: once a backup owner is
/// admitted, shutdown closes new admission and retires the schedule, but MUST
/// keep `DbWorker` open and usable for the admitted owner's bookkeeping until
/// the owner drops, then close cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admitted_backup_owner_completes_db_work_under_shutdown_before_db_closes() {
  let dir = temp_dir("backup-owner-order");
  let worker = start_worker(&dir).await;
  let rg = RestoreGate::new();
  let bg = BackupGate::with_restore_gate(rg.clone());

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(rg);
  opts.backup_gate = Some(bg.clone());
  let lifecycle = start_lifecycle(opts).await;

  // Admit a backup owner before shutdown is requested.
  let owner = bg.try_admit_owner().expect("admit backup owner");

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(500))
    .await;
  assert_eq!(wait, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::BackupDraining)
  );
  assert!(bg.is_closed(), "new backup admissions must be closed");
  assert!(
    !worker.is_shutdown(),
    "DbWorker must remain open while an admitted backup owner is active"
  );

  // Admitted owner's DB bookkeeping must succeed even after admission close
  // and schedule retirement/interrupt have already run.
  worker
    .submit(|conn| {
      conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('backup_order_test', 'committed')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("admitted owner DB write must succeed during Pending(BackupDraining)");

  // Releasing the owner lets the coordinator finish cleanly and close DB.
  drop(owner);
  let settled = lifecycle
    .wait_for_finished(ShutdownAction::Quit, 1, Duration::from_secs(5))
    .await;
  assert!(
    matches!(
      settled,
      ShutdownWait::Finished(ref o)
        if o.action == ShutdownAction::Quit
          && o.exit_class == ShutdownExitClass::Clean
          && o.full_save_ok == Some(true)
    ),
    "coordinator must settle cleanly after admitted owner drops: {settled:?}"
  );
  assert!(worker.is_shutdown());

  // Verify the write committed under pending shutdown persisted cleanly.
  let verify = start_worker(&dir).await;
  let stored: String = verify
    .submit(|conn| {
      let val: String = conn.query_row(
        "SELECT value FROM settings WHERE key = 'backup_order_test'",
        [],
        |row| row.get(0),
      )?;
      Ok(val)
    })
    .await
    .expect("read persisted setting");
  assert_eq!(stored, "committed");
  let _ = verify.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn coordinator_panic_during_active_restore_never_publishes_finished_or_releases_work() {
  let dir = temp_dir("panic-restore");
  let worker = start_worker(&dir).await;
  let rg = RestoreGate::new();
  let bg = BackupGate::with_restore_gate(rg.clone());

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(bg.clone());
  let lifecycle = start_lifecycle(opts).await;

  // Active restore holds the gate/DB, so shutdown parks in Pending(RestoreSettling).
  let _restore_guard = rg.acquire().await.expect("acquire restore permit");
  let pending = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_millis(80))
    .await;
  assert_eq!(pending, ShutdownWait::TimedOut);
  assert_eq!(
    lifecycle.state(),
    ShutdownState::Pending(PendingReason::RestoreSettling)
  );

  // Simulate coordinator unwind/panic while the active restore still owns the DB (`C-01`).
  let inner = Arc::clone(&lifecycle.inner);
  let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
    let _guard = super::CoordinatorPanicGuard {
      inner,
      completed_normally: false,
    };
    panic!("simulated coordinator panic while restore owns DB");
  }));

  assert!(matches!(
    lifecycle.state(),
    ShutdownState::CoordinatorFailed { .. }
  ));
  assert!(
    lifecycle.has_owned_work(),
    "unsettled coordinator failure must keep has_owned_work() == true"
  );
  assert_eq!(
    rg.admission(),
    crate::features::backup::RestoreAdmission::Stopped
  );
  assert!(bg.is_closed());
  assert!(
    !worker.is_shutdown(),
    "DB must remain open while active restore owns it"
  );

  drop(_restore_guard);
  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn coordinator_panic_during_parser_retirement_returns_coordinator_failed() {
  let dir = temp_dir("panic-parser");
  let worker = start_worker(&dir).await;
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  let rg = RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(BackupGate::with_restore_gate(rg));
  opts.retire_parser_pool = Some(Arc::new(|_| {
    Box::pin(async {
      panic!("simulated coordinator panic during parser retirement");
    })
  }));
  let lifecycle = start_lifecycle(opts).await;

  let wait = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  assert!(
    matches!(wait, ShutdownWait::CoordinatorFailed(_)),
    "coordinator panic during parser retirement must return CoordinatorFailed: {wait:?}"
  );
  assert!(lifecycle.has_owned_work());

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_panic_after_settlement_before_stop_server_still_triggers_stop_server() {
  use crate::features::backup::{RestoreOperation, RestoreOutcome, RestoreSettlement};

  let dir = temp_dir("restore-panic-post-settle");
  let worker = start_worker(&dir).await;
  let rg = RestoreGate::new();
  let bg = BackupGate::with_restore_gate(rg.clone());
  let intent = Arc::new(ShutdownIntent::new());

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(bg);
  opts.shutdown_intent = Some(Arc::clone(&intent));
  let lifecycle = start_lifecycle(opts).await;

  let op = RestoreOperation::with_id(dir.clone(), "op-post-settle-panic".to_string());
  let rg_task = rg.clone();
  let worker_task = Arc::clone(&worker);
  let mut slot = rg.handle_slot().lock().await;
  rg.spawn_registered_restore(&mut slot, move || {
    tokio::spawn(async move {
      let _guard = rg_task
        .try_acquire(worker_task, op)
        .expect("acquire native restore");
      rg_task.settle_and_release(RestoreSettlement::Finished(RestoreOutcome::Ok {
        pre_restore_path: std::path::PathBuf::from("pre.sqlite"),
        checkpoint_warning: None,
      }));
      panic!("simulated crash after settlement before requesting StopServer");
    })
  })
  .expect("register restore task");
  drop(slot);

  let settled = tokio::time::timeout(Duration::from_secs(5), lifecycle.wait_for_any_finished())
    .await
    .expect("coordinator must observe post-settlement panic and finish StopServer");
  assert_eq!(settled.action, ShutdownAction::StopServer);
  assert_eq!(intent.action(), Some(ShutdownAction::StopServer));
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_completion_without_gate_notification_is_observed_by_coordinator() {
  let dir = temp_dir("restore-no-notify");
  let worker = start_worker(&dir).await;
  let rg = RestoreGate::new();
  let bg = BackupGate::with_restore_gate(rg.clone());
  let intent = Arc::new(ShutdownIntent::new());

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(bg);
  opts.shutdown_intent = Some(Arc::clone(&intent));
  let lifecycle = start_lifecycle(opts).await;

  let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
  let worker_task = Arc::clone(&worker);
  let mut slot = rg.handle_slot().lock().await;
  rg.spawn_registered_restore(&mut slot, move || {
    tokio::spawn(async move {
      let _ = release_rx.await;
      // Close worker and exit WITHOUT sending any RestoreGate notification (`H-01`).
      let _ = worker_task.close(Duration::from_secs(5)).await;
    })
  })
  .expect("register restore task");
  drop(slot);

  let _ = release_tx.send(());
  let settled = tokio::time::timeout(Duration::from_secs(5), lifecycle.wait_for_any_finished())
    .await
    .expect("coordinator awaiting JoinHandle directly must catch completion with no gate notify");
  assert_eq!(settled.action, ShutdownAction::StopServer);
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_restore_cannot_reap_unobserved_completed_handle_while_coordinator_attached() {
  let rg = RestoreGate::new();
  rg.attach_coordinator();

  let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
  {
    let mut slot = rg.handle_slot().lock().await;
    rg.spawn_registered_restore(&mut slot, move || {
      tokio::spawn(async move {
        let _ = done_tx.send(());
      })
    })
    .expect("register restore task");
  }
  done_rx.await.expect("restore task completed");
  // Wait until the JoinHandle reports finished.
  loop {
    let slot = rg.handle_slot().lock().await;
    if slot.as_ref().is_some_and(|h| h.is_finished()) {
      break;
    }
    drop(slot);
    tokio::task::yield_now().await;
  }

  // While coordinator has not observed the handle, routes cannot reap or overwrite it (`H-01`).
  {
    let slot = rg.handle_slot().lock().await;
    let handle = slot.as_ref().expect("handle still present");
    assert!(
      !rg.is_slot_handle_reapable(handle),
      "unobserved completed handle must not be reapable by routes"
    );
  }
  assert!(
    rg.try_reserve_handle_slot().is_err(),
    "concurrent restore must be refused until coordinator marks handle observed"
  );

  // Once coordinator marks the restore observed, slot reservation succeeds.
  rg.mark_restore_observed();
  assert!(rg.try_reserve_handle_slot().is_ok());
}

#[tokio::test]
async fn restart_requested_after_quit_committed_keeps_quit_authoritative() {
  let dir = temp_dir("restart-after-quit");
  let worker = start_worker(&dir).await;
  let intent = Arc::new(ShutdownIntent::new());
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  let rg = RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(BackupGate::with_restore_gate(rg));
  opts.shutdown_intent = Some(Arc::clone(&intent));
  let lifecycle = start_lifecycle(opts).await;

  let quit = lifecycle
    .request_shutdown(ShutdownAction::Quit, Duration::from_secs(5))
    .await;
  assert!(matches!(
    quit,
    ShutdownWait::Finished(ref o) if o.action == ShutdownAction::Quit
  ));
  assert!(intent.is_exit_committed());
  assert_eq!(
    intent.commit_exit_action().map(|c| c.action),
    Some(ShutdownAction::Quit)
  );

  // Late Restart request after Quit is committed must NOT override the committed Quit action.
  intent.request(ShutdownAction::Restart);
  assert_eq!(
    intent.commit_exit_action().map(|c| c.action),
    Some(ShutdownAction::Quit)
  );
  assert!(matches!(
    lifecycle.state(),
    ShutdownState::Finished(ref o) if o.action == ShutdownAction::Quit
  ));
  let _ = std::fs::remove_dir_all(&dir);
}

/// `F1`: when fatal `Quit` overrides an uncommitted `Restart`, a waiter parked
/// in `wait_for_finished(ShutdownAction::Restart, ..)` wakes with the committed
/// fatal `Quit` (`exit_code == 1`) instead of timing out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_finished_wakes_restart_waiter_when_fatal_quit_overrides_restart() {
  let dir = temp_dir("fatal-overrides-restart");
  let worker = start_worker(&dir).await;
  let intent = Arc::new(ShutdownIntent::new());
  let recovery = Arc::new(StartupRecoveryGate::new());
  recovery.begin();

  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  let rg = RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(BackupGate::with_restore_gate(rg));
  opts.shutdown_intent = Some(Arc::clone(&intent));
  opts.startup_recovery = Some(Arc::clone(&recovery));
  let lifecycle = start_lifecycle(opts).await;

  let restart_snap = intent.request(ShutdownAction::Restart);
  let waiter_lifecycle = lifecycle.clone();
  let waiter = tokio::spawn(async move {
    waiter_lifecycle
      .wait_for_finished(
        ShutdownAction::Restart,
        restart_snap.sequence,
        Duration::from_secs(5),
      )
      .await
  });

  // Override uncommitted Restart with fatal Quit before recovery ends.
  let (fatal_snap, _dialog_tx) = intent.request_fatal_quit_with_dialog();
  assert_eq!(fatal_snap.action, Some(ShutdownAction::Quit));
  assert!(fatal_snap.fatal);
  recovery.end();

  let settled = waiter.await.expect("waiter joins");
  match settled {
    ShutdownWait::Finished(outcome) => {
      assert_eq!(outcome.action, ShutdownAction::Quit);
      assert_eq!(outcome.exit_code, 1);
      assert!(outcome.handled_sequence >= fatal_snap.sequence);
    }
    other => panic!("expected fatal Quit to wake Restart waiter, got {other:?}"),
  }
  let _ = std::fs::remove_dir_all(&dir);
}

/// `F3`: `enter_startup_settling` must never overwrite `CoordinatorFailed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enter_startup_settling_never_overwrites_coordinator_failed() {
  let dir = temp_dir("startup-settling-guard");
  let worker = start_worker(&dir).await;
  let mut opts = LifecycleOptions::new(
    dir.clone(),
    Arc::clone(&worker),
    create_console_logger(),
    "127.0.0.1",
    0,
  );
  let rg = RestoreGate::new();
  opts.restore_gate = Some(rg.clone());
  opts.backup_gate = Some(BackupGate::with_restore_gate(rg));
  let lifecycle = start_lifecycle(opts).await;

  lifecycle.fail_coordinator_for_test("injected coordinator failure");
  lifecycle.enter_startup_settling();

  assert!(
    matches!(
      lifecycle.state(),
      ShutdownState::CoordinatorFailed { ref detail } if detail == "injected coordinator failure"
    ),
    "CoordinatorFailed must not be overwritten by StartupSettling: {:?}",
    lifecycle.state()
  );
  assert!(lifecycle.has_owned_work());

  let _ = worker.close(Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&dir);
}
