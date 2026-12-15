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

use crate::core::config::SHUTDOWN_FULL_SAVE_TIMEOUT_MS;
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::db::migrations::run_migrations;
use crate::core::db::pragmas::{apply_pragmas, check_integrity};
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// Bounded number of jobs queued for the DB worker before submitters
/// wait. One desktop user; this bounds memory, not throughput.
pub const DB_WORKER_QUEUE_CAPACITY: usize = 64;

/// A unit of work for the worker thread. The closure receives the owned
/// connection and is responsible for answering its own `oneshot`.
type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// Handle to the single DB worker thread. Clone the `Arc<DbWorker>` (or
/// share `&DbWorker`) to submit from many tasks; shut down by consuming
/// the last handle via [`DbWorker::shutdown`].
pub struct DbWorker {
  sender: Mutex<Option<mpsc::Sender<Job>>>,
  handle: Mutex<Option<std::thread::JoinHandle<FullSaveResult>>>,
}

impl DbWorker {
  /// Spawn the worker thread and run startup on it (open → pragmas →
  /// migrations → integrity check), blocking until startup reports.
  /// Prefer [`DbWorker::start`](Self::start) from async code.
  pub fn start_blocking(
    db_path: PathBuf,
    attachments_dir: PathBuf,
    logger: SharedLogger,
  ) -> Result<Self> {
    let (worker, startup_rx) = Self::spawn_inner(db_path, attachments_dir, logger);
    match startup_rx.recv() {
      Ok(Ok(())) => Ok(worker),
      Ok(Err(err)) => {
        // The thread returns right after reporting failure; join it so
        // the connection is closed before the caller sees the error.
        worker.join_handle_blocking();
        Err(err)
      }
      Err(_) => {
        worker.join_handle_blocking();
        Err(CoreError::WorkerShutdown)
      }
    }
  }

  /// Async startup: runs the blocking startup wait off the async runtime.
  pub async fn start(
    db_path: PathBuf,
    attachments_dir: PathBuf,
    logger: SharedLogger,
  ) -> Result<Self> {
    tokio::task::spawn_blocking(move || Self::start_blocking(db_path, attachments_dir, logger))
      .await
      .map_err(|_| CoreError::WorkerShutdown)?
  }

  fn spawn_inner(
    db_path: PathBuf,
    attachments_dir: PathBuf,
    logger: SharedLogger,
  ) -> (Self, std::sync::mpsc::Receiver<Result<()>>) {
    let (sender, mut receiver) = mpsc::channel::<Job>(DB_WORKER_QUEUE_CAPACITY);
    let (startup_tx, startup_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
    let thread_logger = logger.clone();
    let handle = std::thread::spawn(move || -> FullSaveResult {
      // --- Startup, on this thread, in bootstrap order ---
      let startup: Result<Connection> = (|| {
        if let Some(parent) = db_path.parent() {
          if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
          }
        }
        let mut conn = Connection::open(&db_path)?;
        let stale = apply_pragmas(&conn)?;
        if !stale.is_empty() {
          thread_logger.warn(
            "Storage settings could not be fully applied to this database",
            &[
              ("event", json!("db_storage_pragmas_stale")),
              ("pragmas", json!(stale.join(","))),
            ],
          );
        }
        thread_logger.info("Database connection established", &[("event", json!("db_init"))]);
        run_migrations(&mut conn, &attachments_dir, thread_logger.as_ref())?;
        if !check_integrity(&conn) {
          thread_logger.error(
            "Database integrity check failed",
            &[("event", json!("db_integrity"))],
          );
          return Err(CoreError::IntegrityFailed(
            "integrity_check did not report a single ok row".to_string(),
          ));
        }
        Ok(conn)
      })();

      let mut conn = match startup {
        Ok(conn) => {
          let _ = startup_tx.send(Ok(()));
          conn
        }
        Err(err) => {
          let _ = startup_tx.send(Err(err));
          return FullSaveResult::failure("database startup failed");
        }
      };

      // --- Job loop: drain until every sender is dropped ---
      while let Some(job) = receiver.blocking_recv() {
        job(&mut conn);
      }

      // --- Shutdown: bounded full save, then close even on failure ---
      let result = full_save_to_main_file(&conn, SHUTDOWN_FULL_SAVE_TIMEOUT_MS);
      if !result.ok {
        thread_logger.error(
          "Database full save failed",
          &[
            ("event", json!("db_full_save_failed")),
            (
              "detail",
              json!(result.detail.clone().unwrap_or_else(|| "unknown".to_string())),
            ),
          ],
        );
      }
      drop(conn);
      result
    });

    (
      Self {
        sender: Mutex::new(Some(sender)),
        handle: Mutex::new(Some(handle)),
      },
      startup_rx,
    )
  }

  fn join_handle_blocking(&self) {
    let handle = self.handle.lock().ok().and_then(|mut g| g.take());
    if let Some(handle) = handle {
      let _ = handle.join();
    }
  }

  /// Runs `f` with `&mut Connection` on the worker thread and awaits its
  /// result. After shutdown (or if the worker died) this returns
  /// [`CoreError::WorkerShutdown`] — it never panics.
  pub async fn submit<F, T>(&self, f: F) -> Result<T>
  where
    F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    T: Send + 'static,
  {
    let sender = {
      let guard = self
        .sender
        .lock()
        .map_err(|_| CoreError::WorkerShutdown)?;
      guard.clone().ok_or(CoreError::WorkerShutdown)?
    };
    let (tx, rx) = oneshot::channel::<Result<T>>();
    let job: Job = Box::new(move |conn: &mut Connection| {
      let result = f(conn);
      let _ = tx.send(result);
    });
    sender
      .send(job)
      .await
      .map_err(|_| CoreError::WorkerShutdown)?;
    rx.await.map_err(|_| CoreError::WorkerShutdown)?
  }

  /// Runs the bounded full save (`wal_checkpoint(TRUNCATE)`) on the
  /// worker thread. A busy checkpoint is reported in the result, not
  /// thrown.
  pub async fn full_save(&self, timeout_ms: u64) -> Result<FullSaveResult> {
    self
      .submit(move |conn| Ok(full_save_to_main_file(conn, timeout_ms)))
      .await
  }

  /// Begins shutdown without consuming the handle: stops accepting new
  /// jobs (later submits fail with [`CoreError::WorkerShutdown`]) while
  /// the worker drains what is already queued. [`DbWorker::shutdown`]
  /// also does this; this entry point exists for shared `Arc<DbWorker>`
  /// handles that must observe the rejection.
  pub fn begin_shutdown(&self) {
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
  }

  /// True once shutdown has begun (no further jobs are accepted).
  pub fn is_shutdown(&self) -> bool {
    self
      .sender
      .lock()
      .map(|g| g.is_none())
      .unwrap_or(true)
  }

  /// Bounded shutdown: stop accepting jobs, drain the queue, checkpoint,
  /// close. Returns the checkpoint result (busy is a reported failure,
  /// not an error and not a hang). If the worker does not finish within
  /// `deadline`, returns a failure result describing the timeout; the
  /// worker thread is detached and still closes the connection when it
  /// drains.
  pub async fn shutdown(self, deadline: Duration) -> FullSaveResult {
    tokio::task::spawn_blocking(move || self.shutdown_blocking(deadline))
      .await
      .unwrap_or_else(|_| FullSaveResult::failure("database worker shutdown task failed"))
  }

  /// Synchronous bounded shutdown (see [`DbWorker::shutdown`]).
  pub fn shutdown_blocking(self, deadline: Duration) -> FullSaveResult {
    // Stop accepting new jobs; the worker drains what is queued, then
    // checkpoints and closes.
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
    let handle = match self.handle.lock() {
      Ok(mut guard) => guard.take(),
      Err(_) => None,
    };
    let Some(handle) = handle else {
      return FullSaveResult::failure("database worker already shut down");
    };
    let started = Instant::now();
    loop {
      if handle.is_finished() {
        return handle.join().unwrap_or_else(|_| {
          FullSaveResult::failure("database worker thread panicked during shutdown")
        });
      }
      if started.elapsed() >= deadline {
        // Detach: dropping the JoinHandle lets the thread finish the
        // drain/checkpoint/close in the background.
        return FullSaveResult::failure(format!(
          "database worker did not shut down within {}ms",
          deadline.as_millis()
        ));
      }
      std::thread::sleep(Duration::from_millis(1));
    }
  }
}

impl std::fmt::Debug for DbWorker {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("DbWorker")
      .field("shutdown", &self.is_shutdown())
      .finish_non_exhaustive()
  }
}

impl Drop for DbWorker {
  fn drop(&mut self) {
    // Dropping the sender lets the worker drain, checkpoint and close
    // on its own thread; the JoinHandle is detached.
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
  }
}
