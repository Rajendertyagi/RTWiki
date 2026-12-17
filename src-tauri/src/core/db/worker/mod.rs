//! Single dedicated DB worker thread owning the one `rusqlite::Connection`.
//!
//! Plan §3.2/§2.2 concurrency model: `rusqlite::Connection` is `Send` but
//! not `Sync`, and Axum runs on a multi-threaded Tokio runtime, so all
//! database work is submitted as closures over an `mpsc` channel and
//! answered via `oneshot`. This serializes database access exactly like
//! the single-threaded Bun server, keeps `BEGIN IMMEDIATE` unambiguous,
//! and makes `SQLITE_BUSY` structurally impossible between RTWiki's own
//! requests. There is no read pool in Phase 2 (a later optimisation
//! behind the same interface, only if benchmarks justify it).
//!
//! - Bounded queue ([`DB_WORKER_QUEUE_CAPACITY`]): admission is bounded
//!   before work is queued, never an unbounded channel.
//! - Jobs submitted after shutdown are rejected with
//!   [`CoreError::WorkerShutdown`], never a panic.
//! - Startup runs on the worker thread: create the data directory if
//!   needed, open the database at the configured path, apply pragmas in
//!   order, run migrations (with the attachments dir), then the
//!   integrity check. Any failure is reported to the caller as `Err`
//!   (mirroring bootstrap's open/migrate/integrity step) and the thread
//!   exits without panicking.
//! - Shutdown drains queued jobs, runs the bounded
//!   `wal_checkpoint(TRUNCATE)` full save, then closes the connection —
//!   even when the checkpoint reports busy. The caller-visible wait is
//!   bounded by the deadline passed to [`DbWorker::shutdown`].
//! - The handle is **restartable** ([`DbWorker::close`] then
//!   [`DbWorker::reopen`], same `Arc`): a restore must close the
//!   connection before moving the database file aside, and must reopen it
//!   after a successful rollback so the running server stays usable. Bun's
//!   `closeDatabase()`/`initDatabase()` pair does the same on a module
//!   singleton; here the singleton is this handle, so no call site changes.

mod handle;
mod thread;

use crate::core::db::checkpoint::FullSaveResult;
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::mpsc;

/// Bounded number of jobs queued for the DB worker before submitters
/// wait. One desktop user; this bounds memory, not throughput.
pub const DB_WORKER_QUEUE_CAPACITY: usize = 64;

/// A unit of work for the worker thread. The closure receives the owned
/// connection and is responsible for answering its own `oneshot`.
type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// A spawned worker thread: its join handle plus the channel on which the
/// thread reports its final full-save result (so a bounded close can wait with
/// `recv_timeout` instead of polling `is_finished`).
type WorkerThread = (
  std::thread::JoinHandle<FullSaveResult>,
  std::sync::mpsc::Receiver<FullSaveResult>,
);

/// What is needed to (re)spawn the worker thread. Held by the handle so
/// [`DbWorker::reopen`] can start a new thread after a restore closed the
/// previous one, exactly as `initDatabase(dataDir)` reopens Bun's singleton.
#[derive(Clone)]
struct WorkerSpec {
  db_path: PathBuf,
  attachments_dir: PathBuf,
  logger: SharedLogger,
}

/// Result of closing the worker: the bounded full save, and whether the
/// thread actually finished within the deadline. A busy checkpoint is a
/// reported failure inside `full_save` but still `closed: true`; a timeout
/// is `closed: false` and the thread is detached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseResult {
  pub full_save: FullSaveResult,
  pub closed: bool,
}

/// Handle to the single DB worker thread. Clone the `Arc<DbWorker>` (or
/// share `&DbWorker`) to submit from many tasks; close it via
/// [`DbWorker::close`] (shared, reopenable) or consume it via
/// [`DbWorker::shutdown`].
pub struct DbWorker {
  sender: Mutex<Option<mpsc::Sender<Job>>>,
  handle: Mutex<Option<WorkerThread>>,
  /// Completion channel of a close that timed out. The detached thread still
  /// owns the connection until it reports here, so a later close or reopen
  /// waits on this instead of spawning a second owner of the same database
  /// file. Taken out of the mutex while waiting and put back on timeout, so
  /// it is never received from twice.
  detached_close: Mutex<Option<std::sync::mpsc::Receiver<FullSaveResult>>>,
  spec: Mutex<Option<WorkerSpec>>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::error::{CoreError, Result};
  use crate::core::logging::create_console_logger;
  use std::path::PathBuf;
  use std::sync::atomic::{AtomicU64, Ordering};
  use std::sync::Arc;
  use std::time::Duration;

  static COUNTER: AtomicU64 = AtomicU64::new(0);

  fn temp_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-worker-test-{label}-{}-{}",
      std::process::id(),
      COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp root");
    dir
  }

  async fn start_worker(dir: &std::path::Path) -> DbWorker {
    DbWorker::start(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      create_console_logger(),
    )
    .await
    .expect("worker starts")
  }

  #[tokio::test]
  async fn panicking_job_is_contained_and_rolled_back() {
    let dir = temp_root("panic");
    let worker = start_worker(&dir).await;

    // A job that opens a transaction, does work, then panics.
    let outcome = worker
      .submit(|conn| -> Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        conn.execute_batch("CREATE TABLE panic_probe (id INTEGER)")?;
        panic!("boom");
      })
      .await;
    assert!(
      outcome.is_err(),
      "the panicking job never answers; the caller sees a shutdown, not a crash"
    );

    // The open transaction was rolled back and the worker still serves.
    let (autocommit, probe_table) = worker
      .submit(|conn| {
        let probe_table: i64 = conn.query_row(
          "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'panic_probe'",
          [],
          |row| row.get(0),
        )?;
        Ok((conn.is_autocommit(), probe_table))
      })
      .await
      .expect("next job succeeds");
    assert!(autocommit, "the panicked job's transaction was rolled back");
    assert_eq!(probe_table, 0, "rolled-back work left nothing behind");

    worker
      .submit(|conn| {
        conn.execute_batch("CREATE TABLE after_panic (id INTEGER)")?;
        Ok(true)
      })
      .await
      .expect("worker keeps serving after a panic");

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[tokio::test]
  async fn reopen_refuses_when_close_times_out() {
    let dir = temp_root("reopen");
    let worker = Arc::new(start_worker(&dir).await);

    // Hold the connection in a job until the test releases it, so the
    // bounded close cannot finish while we probe.
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let busy = {
      let worker = worker.clone();
      tokio::spawn(async move {
        worker
          .submit(move |conn| {
            let _ = release_rx.recv();
            conn.execute_batch("SELECT 1")?;
            Ok(())
          })
          .await
      })
    };
    // Let the job reach the worker thread.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let first = worker
      .reopen(Duration::from_millis(10))
      .await
      .expect_err("a timed-out close must refuse the reopen");
    assert!(
      matches!(first, CoreError::WorkerNotClosed(_)),
      "unexpected error: {first:?}"
    );

    // The first close detached the old thread, which still owns the
    // connection: a second immediate reopen must also be refused instead of
    // spawning a replacement over the same database file.
    let second = worker
      .reopen(Duration::from_millis(10))
      .await
      .expect_err("a still-running detached close must refuse the reopen");
    assert!(
      matches!(second, CoreError::WorkerNotClosed(_)),
      "unexpected error: {second:?}"
    );

    // A plain close must not report the handle closed while that thread runs.
    let probe = worker.close(Duration::from_millis(10)).await;
    assert!(
      !probe.closed,
      "a detached close still running is not reported closed"
    );

    // Release the job: the detached thread drains, checkpoints and closes.
    release_tx.send(()).expect("release the held job");
    let _ = busy.await;

    // The detached close has now reported; the reopen may spawn a new owner.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen succeeds once the old worker closed");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn join_bounded_times_out_without_polling() {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
      std::thread::sleep(Duration::from_millis(300));
      let result = FullSaveResult::success();
      let _ = done_tx.send(result.clone());
      result
    });
    let started = std::time::Instant::now();
    let (close, detached) = super::thread::join_bounded(handle, done_rx, Duration::from_millis(10));
    assert!(!close.closed);
    assert!(
      started.elapsed() < Duration::from_millis(200),
      "join_bounded returned at the deadline, not after the worker finished"
    );
    // The completion channel survives the timeout, so the caller can still
    // observe the detached thread instead of losing it.
    let detached = detached.expect("the completion channel is kept on timeout");
    let reported = detached
      .recv_timeout(Duration::from_secs(5))
      .expect("the detached thread reports its full save");
    assert!(reported.ok);
  }
}

