use super::super::*;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::file_ops::{
  MaintenanceConnection, RealRestoreFileOps, RestoreFileOps,
};
use crate::features::backup::restore_service::ledger::LedgerStage;
use crate::features::backup::restore_service::operation::finish_restore_operation_with_lease;
use crate::features::backup::restore_service::operation::RestoreSettlement;
use crate::features::backup::restore_service::types::RestoreFailure;

use super::helpers::{fixture, operation_id, NATIVE_TEST_LOCK};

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
  let shutdown_intent = Arc::new(crate::core::shutdown_intent::ShutdownIntent::new());
  let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();

  let task = tokio::spawn(native_restore_task(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    "rtwiki-backup-daily".to_string(),
    create_console_logger(),
    Arc::clone(&shutdown_intent),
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
    shutdown_intent.is_requested(),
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
  let shutdown_intent = Arc::new(crate::core::shutdown_intent::ShutdownIntent::new());
  let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();

  crate::features::backup::restore_service::operation::install_terminal_write_hook(|| {
    panic!("simulated terminal-write blocking panic dropping backup lease");
  });

  let task = tokio::spawn(native_restore_task(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    "rtwiki-backup-daily".to_string(),
    create_console_logger(),
    Arc::clone(&shutdown_intent),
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
  assert!(shutdown_intent.is_requested());
  assert!(backup_gate().wait_idle(Duration::from_secs(5)).await);

  let persisted = ControlLedger::open_existing(dir.path())
    .expect("open ledger")
    .find(&accepted_id)
    .expect("query ledger")
    .expect("durable record exists");
  assert_eq!(persisted.stage, LedgerStage::NeedsRecovery);
}
