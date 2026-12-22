//! P1.4/P2.1: a completed-id persistence failure is surfaced, not swallowed.
//!
//! Deliberately one test in its own target: the failure marks the process-wide
//! restore registry history-unavailable, which must not leak into other
//! suites (the same isolation reason as `embedded_shutdown_deferral.rs`).

mod common;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::backup::restore_service::ControlLedger;
use rtwiki_lib::features::backup::{
  begin_restore_operation, finish_restore_operation, BeginRestoreError, RestoreOutcome,
  RestoreSettlement,
};
use std::sync::Arc;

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
  ControlLedger::init_new(&data_dir).expect("control ledger");

  let operation = begin_restore_operation(data_dir.clone(), None)
    .await
    .expect("the restore slot is free");

  // Remove the control ledger before terminal settlement so
  // `finish_restore_operation` (`ControlLedger::open_existing`) fails closed.
  for suffix in ["", "-wal", "-shm"] {
    let _ = std::fs::remove_file(data_dir.join(format!("restore-control.sqlite{suffix}")));
  }
  assert!(
    !data_dir.join("restore-control.sqlite").exists(),
    "control ledger must be removed before settlement"
  );
  operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: data_dir.join("rtwiki.pre-restore-test.sqlite"),
  }));

  let settled = finish_restore_operation(&operation).await;
  assert!(
    !settled,
    "a missing control ledger at settlement must report an unsettled history write"
  );

  // The registry latched the failure and refuses the next restore instead of
  // silently losing the duplicate guarantee.
  match begin_restore_operation(data_dir.clone(), None).await {
    Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
    other => panic!("expected the history refusal, got {other:?}"),
  }
  let _ = worker.close(std::time::Duration::from_secs(5)).await;
}
