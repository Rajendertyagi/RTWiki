use super::rollback::*;
use super::*;

/// When the live database cannot be proven original after a failed maintenance
/// step, native settlement refuses to reopen it, settles fail-closed as
/// `NeedsRecovery`, and persists that state in the control ledger.
#[tokio::test]
async fn a_reopen_failure_after_a_failed_maintenance_is_surfaced() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;

  let settlement = run_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(MaintenanceFaultOps::corrupt_and_fail()),
    DEADLINE,
  )
  .await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "expected fail-closed NeedsRecovery: {settlement:?}"
  );
  assert!(fx.worker.is_shutdown());
  let status = ledger_restore_status(&fx.data_dir(), None).expect("ledger status");
  assert_eq!(
    status.stage,
    RestoreStage::NeedsRecovery,
    "a closed worker that cannot prove/reopen the original is a recovery state"
  );
}

/// The same failure on the spawned path requests controlled shutdown: the
/// server must not stay alive on a permanently closed worker.
#[tokio::test]
async fn a_reopen_failure_requests_shutdown_through_the_native_task() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  let shutdown = Arc::new(ShutdownIntent::new());

  let operation = spawn_native_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    Arc::clone(&shutdown),
    chrono::Utc::now(),
    Arc::new(MaintenanceFaultOps::corrupt_and_fail()),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  let _ = restore_gate().join_restore_task(DEADLINE).await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert_eq!(
    shutdown.action(),
    Some(ShutdownAction::StopServer),
    "a recovery state stops the server instead of leaving it on a dead database"
  );
  assert!(fx.worker.is_shutdown());
  let status = ledger_restore_status(&fx.data_dir(), Some(operation.id())).expect("ledger status");
  assert_eq!(status.stage, RestoreStage::NeedsRecovery);
  assert_eq!(status.operation_id, operation.id());
}
