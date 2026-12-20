//! P1.4/P2.1: a completed-id persistence failure is surfaced, not swallowed.
//!
//! Deliberately one test in its own target: the failure marks the process-wide
//! restore registry history-unavailable, which must not leak into other
//! suites (the same isolation reason as `embedded_shutdown_deferral.rs`).

mod common;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::backup::{
  begin_restore_operation, create_backup, spawn_restore_for_operation, BackupOutcome, BackupSlot,
  BeginRestoreError, RealRestoreFileOps,
};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_history_write_failure_refuses_the_next_restore() {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  let data_dir = base.join("data");
  std::fs::create_dir_all(&data_dir).expect("data dir");
  let worker = Arc::new(
    DbWorker::start(
      data_dir.join("rtwiki.sqlite"),
      data_dir.join("attachments"),
      common::test_logger(),
    )
    .await
    .expect("worker starts"),
  );
  // A backup the restore can consume.
  match create_backup(
    &worker,
    &data_dir,
    BackupSlot::Daily,
    common::test_logger().as_ref(),
  )
  .await
  {
    Ok(BackupOutcome::Ok { .. }) => {}
    other => panic!("backup failed: {other:?}"),
  }
  // A directory at the history record's temp name makes the durable write fail.
  std::fs::create_dir(data_dir.join("restore-operations.json.tmp"))
    .expect("block the history temp file");

  let operation = begin_restore_operation(data_dir.clone(), None)
    .await
    .expect("the restore slot is free");
  spawn_restore_for_operation(
    worker.clone(),
    data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    common::test_logger(),
    tokio_util::sync::CancellationToken::new(),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_secs(10),
    Arc::clone(&operation),
  );
  let settlement = operation.wait().await;
  assert!(settlement.is_ok(), "{settlement:?}");

  // The supervisor's durable write failed; it records that and refuses the
  // next restore instead of silently losing the duplicate guarantee.
  let deadline = std::time::Instant::now() + Duration::from_secs(10);
  loop {
    match begin_restore_operation(data_dir.clone(), None).await {
      Err(BeginRestoreError::HistoryUnavailable { .. }) => break,
      // The supervisor is still finishing its tail.
      Err(BeginRestoreError::Overlapping { .. }) => {}
      other => panic!("expected the history refusal, got {other:?}"),
    }
    assert!(
      std::time::Instant::now() < deadline,
      "the persistence failure was never recorded"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
}
