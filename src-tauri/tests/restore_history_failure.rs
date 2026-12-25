//! P1.4/P2.1: a completed-id persistence failure is surfaced, not swallowed.
//!
//! Deliberately one test in its own target: the failure marks the process-wide
//! restore registry history-unavailable, which must not leak into other
//! suites (the same isolation reason as `embedded_shutdown_deferral.rs`).

mod common;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::backup::restore_service::{
  control_ledger_path, open_control_connection, ControlLedger, RestoreOperationRecord,
};
use rtwiki_lib::features::backup::{
  accept_restore_operation, finish_restore_operation, restore_gate, BeginRestoreError,
  RestoreOperation, RestoreOutcome, RestoreSettlement,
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

  // R3: a history that violates the operation contract is refused at
  // admission, not merely reported by the startup inspection.
  let malformed_id = uuid::Uuid::new_v4().to_string();
  {
    let ledger = ControlLedger::open(&data_dir).expect("ledger");
    ledger
      .record_accepted(&RestoreOperationRecord::accepted(
        malformed_id.clone(),
        "baseline".to_string(),
        "restored".to_string(),
        None,
        Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".to_string()),
        "2026-01-01T00:00:00.000Z",
      ))
      .expect("the well-formed row is written");
  }
  {
    // `succeeded` while the last phase is `accepted`: the copy never
    // committed, so the row cannot be a legal transition. `record_accepted`
    // now refuses such a record, so the illegal state is injected directly.
    let conn =
      open_control_connection(&control_ledger_path(&data_dir), true).expect("ledger connection");
    conn
      .execute(
        "UPDATE restore_operations SET stage = 'succeeded' WHERE operation_id = ?1",
        [&malformed_id],
      )
      .expect("the malformed row is written");
  }
  let probe = RestoreOperation::with_id(data_dir.clone(), uuid::Uuid::new_v4().to_string());
  match accept_restore_operation(restore_gate(), &worker, data_dir.clone(), &probe, None).await {
    Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
    other => panic!("expected the malformed history refusal, got {other:?}"),
  }
  // Clear the malformed row: the refusal did not latch, the history did.
  {
    let conn =
      open_control_connection(&control_ledger_path(&data_dir), true).expect("ledger connection");
    conn
      .execute("DELETE FROM restore_operations", [])
      .expect("clear the malformed row");
  }

  let operation = RestoreOperation::with_id(data_dir.clone(), uuid::Uuid::new_v4().to_string());
  accept_restore_operation(restore_gate(), &worker, data_dir.clone(), &operation, None)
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
  let decided = RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: data_dir.join("rtwiki.pre-restore-test.sqlite"),
    checkpoint_warning: None,
  });
  let waiter = {
    let operation = std::sync::Arc::clone(&operation);
    tokio::spawn(async move { operation.wait().await })
  };

  // The single terminal writer derives the durable stage/detail from `decided`
  // and returns the EFFECTIVE settlement: the missing ledger makes the durable
  // write fail, so `NeedsRecovery` plus the latched history refusal must flow
  // into both the returned value and the operation's in-memory settlement.
  let settled = finish_restore_operation(&operation, decided).await;
  assert!(
    matches!(settled, RestoreSettlement::NeedsRecovery { .. }),
    "a missing control ledger at settlement must report the effective needs-recovery settlement: {settled:?}"
  );
  assert_eq!(
    operation.settlement(),
    Some(settled.clone()),
    "in-memory settlement must equal the effective value, never the optimistic decision"
  );
  // `complete(effective)` wakes waiters after the effective value is stored.
  operation.complete(settled.clone());
  assert_eq!(
    waiter.await.expect("waiter task"),
    settled,
    "wait() must observe the effective settlement after complete(effective)"
  );

  // The registry latched the failure and refuses the next restore instead of
  // silently losing the duplicate guarantee.
  let next = RestoreOperation::with_id(data_dir.clone(), uuid::Uuid::new_v4().to_string());
  match accept_restore_operation(restore_gate(), &worker, data_dir.clone(), &next, None).await {
    Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
    other => panic!("expected the history refusal, got {other:?}"),
  }
  let _ = worker.close(std::time::Duration::from_secs(5)).await;
}
