use super::*;
use crate::features::backup::restore_service::types::RestoreOutcome;
use std::path::{Path, PathBuf};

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
async fn an_operation_settles_once() {
  let dir = TempDir::new("settle");
  let operation = RestoreOperation::with_id(dir.path().to_path_buf(), "op-1".to_string());
  let waiter = {
    let operation = std::sync::Arc::clone(&operation);
    tokio::spawn(async move { operation.wait().await })
  };
  operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: PathBuf::from("x"),
    checkpoint_warning: None,
  }));
  operation.settle(RestoreSettlement::NeedsRecovery {
    detail: "late".to_string(),
  });
  assert_eq!(operation.stage(), RestoreStage::Succeeded);
  let settlement = waiter.await.expect("waiter");
  assert!(settlement.is_ok());
}
