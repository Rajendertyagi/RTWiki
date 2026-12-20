use super::rollback::*;
use super::*;
use tokio_util::sync::CancellationToken;

/// A reopen failure after a successful rollback is not a settled failure: the
/// worker is closed, so the operation settles as needs-recovery and its journal
/// stays for startup instead of being deleted.
#[tokio::test]
async fn a_reopen_failure_after_a_successful_rollback_is_surfaced() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;

  let mut ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  ops.corrupt_after_rollback = true;
  let outcome = perform_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    chrono::Utc::now(),
    Arc::new(ops),
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. }) => {
      // The rolled-back file is corrupt, so the settlement fails closed
      // instead of reporting an ordinary failure.
      assert!(detail.contains("Restart RTWiki to recover"), "{detail}");
    }
    other => panic!("expected swap-failed: {other:?}"),
  }
  assert_eq!(fx.logger.count("error", "restore_reopen_failed"), 1);
  assert!(fx.worker.is_shutdown());
  // Fail closed: the journal stays, so startup will not serve the corrupt DB.
  match read_restore_journal(&fx.data_dir()) {
    RestoreJournalRead::Valid(journal) => assert_eq!(
      journal.stage,
      RestoreStage::NeedsRecovery,
      "a closed worker that cannot reopen is a recovery state"
    ),
    other => panic!("expected the recovery journal: {other:?}"),
  }
}

/// The same failure on the detached path requests the controlled shutdown: the
/// server must not stay alive on a permanently closed worker.
#[tokio::test]
async fn a_reopen_failure_requests_shutdown_through_the_supervisor() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let mut ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  ops.corrupt_after_rollback = true;
  let operation = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    Arc::new(ops),
    DEADLINE,
  );
  let settlement = operation.wait().await;
  assert!(
    matches!(settlement, RestoreSettlement::NeedsRecovery { .. }),
    "{settlement:?}"
  );
  assert!(
    shutdown.is_cancelled(),
    "a recovery state stops the server instead of leaving it on a dead database"
  );
  assert!(fx.worker.is_shutdown());
  match read_restore_journal(&fx.data_dir()) {
    RestoreJournalRead::Valid(journal) => {
      assert_eq!(journal.stage, RestoreStage::NeedsRecovery);
      assert_eq!(journal.operation_id, operation.id());
    }
    other => panic!("expected the recovery journal: {other:?}"),
  }
}
