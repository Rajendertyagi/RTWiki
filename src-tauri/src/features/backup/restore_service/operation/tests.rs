use super::*;
use crate::features::backup::restore_service::types::RestoreOutcome;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct TempDir(PathBuf);

impl TempDir {
  fn new(label: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("rtwiki-op-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Self(dir)
  }
  fn path(&self) -> &Path {
    &self.0
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

#[test]
fn stages_classify() {
  assert!(RestoreStage::NeedsRecovery.is_terminal());
  assert!(!RestoreStage::RollingBack.is_terminal());
  assert!(RestoreStage::PreservingLiveDatabase.may_have_changed_files());
  assert!(!RestoreStage::ClosingDatabase.may_have_changed_files());
}

#[tokio::test]
async fn an_operation_completes_and_wakes_waiters() {
  let dir = TempDir::new("complete");
  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), "op-1".to_string());
  let waiter = {
    let operation = std::sync::Arc::clone(&operation);
    tokio::spawn(async move { operation.wait().await })
  };
  operation.complete(RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: PathBuf::from("x"),
    checkpoint_warning: None,
  }));
  assert_eq!(operation.stage(), RestoreStage::Succeeded);
  let settlement = waiter.await.expect("waiter");
  assert!(settlement.is_ok());
}

#[test]
fn needs_recovery_state_is_distinct() {
  let status = RestoreOperationStatus {
    operation_id: "op".into(),
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: None,
    detail: Some("x".into()),
    settlement: None,
  };
  assert_eq!(status.state(), "needs_recovery");
}

#[test]
fn wire_status_detail_is_populated_for_failed_and_needs_recovery() {
  let failed = RestoreOperationStatus {
    operation_id: "op-failed".into(),
    stage: RestoreStage::Failed,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: None,
    detail: Some("swap failed".into()),
    settlement: Some(RestoreSettlement::Finished(RestoreOutcome::Err(
      super::super::types::RestoreFailure::SwapFailed {
        detail: "swap failed".into(),
        reopen_error: None,
      },
    ))),
  };
  let failed_wire = RestoreOperationWireStatus::from(&failed);
  assert_eq!(failed_wire.state, "failed");
  assert_eq!(failed_wire.detail.as_deref(), Some("swap failed"));

  let needs = RestoreOperationStatus {
    operation_id: "op-needs".into(),
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: None,
    detail: Some("recovery needed".into()),
    settlement: Some(RestoreSettlement::NeedsRecovery {
      detail: "recovery needed".into(),
    }),
  };
  let needs_wire = RestoreOperationWireStatus::from(&needs);
  assert_eq!(needs_wire.state, "needs_recovery");
  assert_eq!(needs_wire.detail.as_deref(), Some("recovery needed"));

  let ok = RestoreOperationStatus {
    operation_id: "op-ok".into(),
    stage: RestoreStage::Succeeded,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: None,
    detail: None,
    settlement: Some(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("x"),
      checkpoint_warning: None,
    })),
  };
  let ok_wire = RestoreOperationWireStatus::from(&ok);
  assert_eq!(ok_wire.state, "succeeded");
  assert_eq!(ok_wire.detail, None);
}

#[tokio::test]
async fn try_begin_blocking_is_atomic_against_shutdown() {
  let gate = super::super::gate::RestoreGate::default();
  assert_eq!(
    gate.admission(),
    super::super::gate::RestoreAdmission::Running
  );
  let guard = gate.try_begin_blocking();
  assert!(guard.is_some());
  drop(guard);

  let mut barrier = gate
    .begin_shutdown(Duration::from_millis(10))
    .await
    .expect("begin shutdown");
  assert!(gate.try_begin_blocking().is_none());
  barrier.commit();
  assert!(gate.try_begin_blocking().is_none());
}

static GLOBAL_GATE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn shutdown_reader_returns_completed_match_false_ready_or_unavailable() {
  let _gate_guard = GLOBAL_GATE_TEST_LOCK.lock().await;
  let dir = TempDir::new("shutdown-read");
  let id = "op-shutdown-match";
  super::registry::record_completed_status(RestoreOperationStatus {
    operation_id: id.into(),
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: Some("2026-01-01T00:00:00.000Z".into()),
    detail: Some("needs recovery".into()),
    settlement: Some(RestoreSettlement::NeedsRecovery {
      detail: "needs recovery".into(),
    }),
  });

  let gate = super::super::gate::restore_gate();
  assert_eq!(
    gate.admission(),
    super::super::gate::RestoreAdmission::Running
  );
  let barrier = gate
    .begin_shutdown(Duration::from_millis(10))
    .await
    .expect("begin shutdown");
  let read =
    super::registry::read_restore_status_bounded(dir.path(), Some(id), || true, None).await;
  match read {
    RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, id);
      assert!(!restore_ready);
    }
    other => panic!("expected Found, got {other:?}"),
  }
  let read_none =
    super::registry::read_restore_status_bounded(dir.path(), Some("missing-id"), || true, None)
      .await;
  assert!(matches!(read_none, RestoreStatusRead::Unavailable { .. }));
  drop(barrier); // uncommitted barrier restores admission
}

#[tokio::test]
async fn cached_completed_does_not_mask_durable_ledger_and_unreadable_forces_ready_false() {
  let _gate_guard = GLOBAL_GATE_TEST_LOCK.lock().await;
  let dir = TempDir::new("status-mask");
  let id = "op-mask";
  super::registry::record_completed_status(RestoreOperationStatus {
    operation_id: id.into(),
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: Some("2026-01-01T00:00:00.000Z".into()),
    detail: Some("needs recovery".into()),
    settlement: None,
  });

  let mut rec = super::super::ledger::RestoreOperationRecord::accepted(
    id.into(),
    "orig".into(),
    "restored".into(),
    Some("rtwiki-backup-daily.sqlite".into()),
    Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".into()),
    "2026-01-01T00:00:00.000Z",
  );
  rec.stage = super::super::ledger::LedgerStage::Succeeded;
  rec.phase = super::super::ledger::ExecutionPhase::Verifying;
  rec.preserved_filename = Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".into());
  rec.preserved_sha256 = Some("00".repeat(32));
  rec.preserved_size = Some(1);
  rec.updated_at = "2026-01-01T00:00:02.000Z".into();
  super::super::ledger::ControlLedger::open(dir.path())
    .unwrap()
    .record_accepted(&rec)
    .unwrap();

  let read =
    super::registry::read_restore_status_bounded(dir.path(), Some(id), || true, None).await;
  match read {
    RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, id);
      assert_eq!(operation.stage, RestoreStage::Succeeded);
      assert!(restore_ready);
    }
    other => panic!("expected Found, got {other:?}"),
  }

  // unreadable ledger + completed fallback => restoreReady false
  let dir2 = TempDir::new("status-unreadable");
  super::registry::record_completed_status(RestoreOperationStatus {
    operation_id: "op-unreadable".into(),
    stage: RestoreStage::NeedsRecovery,
    candidate_filename: None,
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Unknown,
    updated_at: Some("2026-01-01T00:00:00.000Z".into()),
    detail: Some("needs recovery".into()),
    settlement: None,
  });
  std::fs::write(
    dir2.path().join("restore-control.sqlite"),
    b"not a sqlite database",
  )
  .unwrap();
  let read2 =
    super::registry::read_restore_status_bounded(dir2.path(), Some("op-unreadable"), || true, None)
      .await;
  match read2 {
    RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, "op-unreadable");
      assert!(
        !restore_ready,
        "unreadable ledger fallback must force restoreReady false"
      );
    }
    other => panic!("expected Found, got {other:?}"),
  }
}
