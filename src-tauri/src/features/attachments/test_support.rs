//! Shared test fixtures for the attachments slice: one real DB worker on a
//! throwaway directory, so repository and route tests exercise the actual
//! migrated schema instead of a hand-written one.

use crate::core::db::DbWorker;
use crate::core::logging::create_console_logger;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_root(label: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-attachments-test-{label}-{}-{}",
    std::process::id(),
    COUNTER.fetch_add(1, Ordering::SeqCst)
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("create temp root");
  dir
}

/// A started worker plus the directory it owns. [`TestWorker::finish`]
/// closes the worker before deleting the directory: Windows keeps open
/// files locked.
pub(crate) struct TestWorker {
  pub(crate) worker: Arc<DbWorker>,
  dir: PathBuf,
}

impl TestWorker {
  pub(crate) async fn start(label: &str) -> Self {
    let dir = temp_root(label);
    let worker = DbWorker::start(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .await
    .expect("worker starts");
    Self {
      worker: Arc::new(worker),
      dir,
    }
  }

  pub(crate) async fn finish(self) {
    let close = self.worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "worker closes within the deadline");
    let _ = std::fs::remove_dir_all(&self.dir);
  }
}
