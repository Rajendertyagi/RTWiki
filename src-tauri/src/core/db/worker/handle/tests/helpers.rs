use super::super::super::{DbWorker, LifecycleState};
use crate::core::error::Result;
use crate::core::logging::{create_console_logger, LogContext, Logger};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) fn temp_dir(label: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-handle-test-{label}-{}",
    uuid::Uuid::new_v4()
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("create temp dir");
  dir
}

pub(super) async fn start_worker(dir: &std::path::Path) -> DbWorker {
  DbWorker::start(
    dir.join("rtwiki.sqlite"),
    dir.join("attachments"),
    create_console_logger(),
  )
  .await
  .expect("worker starts")
}

/// Waits until the lifecycle matches `want`, yielding to the runtime
/// between reads (no sleeps) so the transition tasks can make progress.
/// `Closing`/`Reopening` are claimed by their owner without a notification,
/// so a `Notify` waiter could miss them; the state itself is the gate.
pub(super) async fn wait_for_lifecycle(worker: &DbWorker, want: impl Fn(LifecycleState) -> bool) {
  let deadline = Instant::now() + Duration::from_secs(20);
  loop {
    let state = *worker.core.lifecycle.lock().expect("lifecycle");
    if want(state) {
      return;
    }
    assert!(
      Instant::now() < deadline,
      "the lifecycle stayed in {state:?}"
    );
    tokio::task::yield_now().await;
  }
}

/// Holds a submitted job on the worker thread until the test releases it,
/// and signals when it is running. Placing a close/reopen abort behind
/// this gate is deterministic: the worker cannot finish before the release.
pub(super) struct HeldJob {
  pub(super) entered: std::sync::mpsc::Receiver<()>,
  pub(super) release: std::sync::mpsc::Sender<()>,
  pub(super) task: tokio::task::JoinHandle<Result<()>>,
}

pub(super) fn hold_job(worker: &Arc<DbWorker>) -> HeldJob {
  let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let worker = Arc::clone(worker);
  let task = tokio::spawn(async move {
    worker
      .submit(move |conn| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
        conn.execute_batch("SELECT 1")?;
        Ok(())
      })
      .await
  });
  HeldJob {
    entered: entered_rx,
    release: release_tx,
    task,
  }
}

/// Logger that can block one startup call on a channel gate, so a test can
/// abort an async start/reopen exactly while the worker thread is starting.
pub(super) struct GateLogger {
  pub(super) armed: AtomicBool,
  pub(super) entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
  pub(super) release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl GateLogger {
  pub(super) fn new() -> (
    Arc<Self>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    (
      Arc::new(Self {
        armed: AtomicBool::new(false),
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
      }),
      entered_rx,
      release_tx,
    )
  }

  pub(super) fn arm(&self) {
    self.armed.store(true, Ordering::SeqCst);
  }
}

impl Logger for GateLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {
    if self.armed.swap(false, Ordering::SeqCst) {
      if let Some(entered) = self.entered.lock().expect("entered gate").take() {
        let _ = entered.send(());
      }
      let _ = self.release.lock().expect("release gate").recv();
    }
  }
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}
