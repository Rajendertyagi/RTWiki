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
  handle: Mutex<Option<std::thread::JoinHandle<FullSaveResult>>>,
  spec: Mutex<Option<WorkerSpec>>,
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
    let worker = Self {
      sender: Mutex::new(None),
      handle: Mutex::new(None),
      spec: Mutex::new(Some(WorkerSpec {
        db_path,
        attachments_dir,
        logger,
      })),
    };
    worker.spawn_and_wait_blocking()?;
    Ok(worker)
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

  /// Starts a fresh worker thread from the stored spec and waits for its
  /// startup to report (open → pragmas → migrations → integrity check).
  fn spawn_and_wait_blocking(&self) -> Result<()> {
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx) = spawn_thread(spec);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(handle);
    match startup_rx.recv() {
      Ok(Ok(())) => Ok(()),
      Ok(Err(err)) => {
        self.abandon_failed_start();
        Err(err)
      }
      Err(_) => {
        self.abandon_failed_start();
        Err(CoreError::WorkerShutdown)
      }
    }
  }

  /// Joins a thread whose startup failed and clears the sender so the
  /// handle reports itself shut down rather than half-open.
  fn abandon_failed_start(&self) {
    self.join_handle_blocking();
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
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

  /// Bounded close on a shared handle: stop accepting jobs, drain the
  /// queue, checkpoint, close. The handle can be reopened afterwards with
  /// [`DbWorker::reopen`].
  ///
  /// A busy checkpoint is a reported failure inside `full_save` but the
  /// connection is still closed (`closed: true`). If the worker does not
  /// finish within `deadline`, `closed` is false: the thread is detached
  /// and still closes the connection when it drains, so a caller that
  /// needs the file handle gone (a restore) must refuse rather than move
  /// the database.
  pub async fn close(&self, deadline: Duration) -> CloseResult {
    let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
    drop(sender);
    let handle = self.handle.lock().ok().and_then(|mut guard| guard.take());
    let Some(handle) = handle else {
      // Idempotent, like Bun's `closeDatabase()` on a cleared singleton.
      return CloseResult {
        full_save: FullSaveResult::success(),
        closed: true,
      };
    };
    tokio::task::spawn_blocking(move || join_bounded(handle, deadline))
      .await
      .unwrap_or_else(|_| CloseResult {
        full_save: FullSaveResult::failure("database worker shutdown task failed"),
        closed: false,
      })
  }

  /// Bounded shutdown of a consumed handle ([`DbWorker::close`] then
  /// drop). Returns the checkpoint result (busy is a reported failure,
  /// not an error and not a hang).
  pub async fn shutdown(self, deadline: Duration) -> FullSaveResult {
    self.close(deadline).await.full_save
  }

  /// Synchronous bounded shutdown (see [`DbWorker::shutdown`]).
  pub fn shutdown_blocking(self, deadline: Duration) -> FullSaveResult {
    // Stop accepting new jobs; the worker drains what is queued, then
    // checkpoints and closes.
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
    let handle = self.handle.lock().ok().and_then(|mut guard| guard.take());
    match handle {
      Some(handle) => join_bounded(handle, deadline).full_save,
      None => FullSaveResult::success(),
    }
  }

  /// Reopens a closed handle on the same database path: spawns a new worker
  /// thread and waits for startup, exactly as Bun's `initDatabase(dataDir)`
  /// after `closeDatabase()`. An open worker is closed first (Bun's
  /// `initDatabase` also replaces an existing singleton).
  ///
  /// Returns the startup error unchanged when the database cannot be
  /// opened or verified; the handle is left closed in that case, so a
  /// caller can never mistake a failed reopen for a served database.
  pub async fn reopen(&self, close_deadline: Duration) -> Result<()> {
    let running = self
      .handle
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false);
    if running {
      let _ = self.close(close_deadline).await;
    }
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx) = spawn_thread(spec);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(handle);
    let startup = tokio::task::spawn_blocking(move || startup_rx.recv())
      .await
      .map_err(|_| CoreError::WorkerShutdown)?;
    match startup {
      Ok(Ok(())) => Ok(()),
      Ok(Err(err)) => {
        self.abandon_failed_start();
        Err(err)
      }
      Err(_) => {
        self.abandon_failed_start();
        Err(CoreError::WorkerShutdown)
      }
    }
  }
}

/// Spawns the worker thread. The thread owns its connection, drains the job
/// queue until every sender is dropped, then runs the bounded full save and
/// closes.
fn spawn_thread(
  spec: WorkerSpec,
) -> (
  mpsc::Sender<Job>,
  std::thread::JoinHandle<FullSaveResult>,
  std::sync::mpsc::Receiver<Result<()>>,
) {
  let WorkerSpec {
    db_path,
    attachments_dir,
    logger,
  } = spec;
  let (sender, mut receiver) = mpsc::channel::<Job>(DB_WORKER_QUEUE_CAPACITY);
  let (startup_tx, startup_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
  let thread_logger = logger;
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

  (sender, handle, startup_rx)
}

/// Waits for the worker thread at most `deadline`, returning whether it
/// finished. Dropping the handle on timeout detaches the thread; it still
/// drains and closes on its own.
fn join_bounded(handle: std::thread::JoinHandle<FullSaveResult>, deadline: Duration) -> CloseResult {
  let started = Instant::now();
  loop {
    if handle.is_finished() {
      let full_save = handle.join().unwrap_or_else(|_| {
        FullSaveResult::failure("database worker thread panicked during shutdown")
      });
      return CloseResult {
        full_save,
        closed: true,
      };
    }
    if started.elapsed() >= deadline {
      return CloseResult {
        full_save: FullSaveResult::failure(format!(
          "database worker did not shut down within {}ms",
          deadline.as_millis()
        )),
        closed: false,
      };
    }
    std::thread::sleep(Duration::from_millis(1));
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
