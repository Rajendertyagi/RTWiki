use super::rollback::*;
use super::*;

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
    RestoreOutcome::Err(RestoreFailure::SwapFailed { reopen_error, .. }) => {
      assert!(reopen_error.is_some(), "{reopen_error:?}")
    }
    other => panic!("expected swap-failed: {other:?}"),
  }
  assert_eq!(fx.logger.count("error", "restore_reopen_failed"), 1);
  assert!(fx.worker.is_shutdown());
}
