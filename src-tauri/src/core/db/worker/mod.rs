//! Single dedicated DB worker thread owning the one `rusqlite::Connection`.
//!
//! Plan Â§3.2/Â§2.2 concurrency model: `rusqlite::Connection` is `Send` but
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
//!   `wal_checkpoint(TRUNCATE)` full save, then closes the connection â€”
//!   even when the checkpoint reports busy. The caller-visible wait is
//!   bounded by the deadline passed to [`DbWorker::shutdown`].
//! - The handle is **restartable** ([`DbWorker::close`] then
//!   [`DbWorker::reopen`], same `Arc`): a restore must close the
//!   connection before moving the database file aside, and must reopen it
//!   after a successful rollback so the running server stays usable. Bun's
//!   `closeDatabase()`/`initDatabase()` pair does the same on a module
//!   singleton; here the singleton is this handle, so no call site changes.
//! - Lifecycle transitions are **cancellation-safe**: every blocking step
//!   that settles the lifecycle runs in its own blocking task holding a
//!   clone of the shared [`WorkerCore`], so dropping or aborting the outer
//!   async future at an `.await` cannot strand the state in `Closing` or
//!   `Reopening`.

mod handle;
mod thread;

use crate::core::db::checkpoint::FullSaveResult;
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Notify};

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

/// Whether opening the worker connection is allowed to create a missing
/// database file. Initial startup uses [`OpenMode::CreateOrOpen`];
/// [`DbWorker::reopen`] and [`DbWorker::reopen_fenced`] strictly use
/// [`OpenMode::OpenExisting`] (`SQLITE_OPEN_READ_WRITE` without
/// `SQLITE_OPEN_CREATE`) so restore settlement can never silently create an
/// empty database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenMode {
  CreateOrOpen,
  /// Used only by `start_backend()` immediately after its
  /// `StartupInspectionSession` has already enforced
  /// `AdmissionPolicy::CreateOrOpen`, avoiding a redundant hot-journal copy.
  CreateOrOpenPreAdmitted,
  OpenExisting,
}

/// What is needed to (re)spawn the worker thread. Held by the handle so
/// [`DbWorker::reopen`] can start a new thread after a restore closed the
/// previous one, exactly as `initDatabase(dataDir)` reopens Bun's singleton.
#[derive(Clone)]
struct WorkerSpec {
  db_path: PathBuf,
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

/// One lifecycle state for the worker slot. Every close/reopen/submit
/// transition is decided under the single mutex guarding this value, so the
/// separate sender and thread slots can never be taken out of order by two
/// callers (a reopen spawning while a close still joins the old thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
  /// A worker thread is live and accepting jobs.
  Running,
  /// A privately reopened worker (restore settlement, G4): the database is
  /// open and ready, but **zero application jobs are accepted** - every
  /// `submit()` refuses with [`CoreError::WorkerShutdown`] - until
  /// [`DbWorker::enable_serving`] promotes it to [`LifecycleState::Running`]
  /// after the terminal ledger write is durable. A close may run from
  /// `FencedOpen` (`FencedOpen -> Closing -> Closed`), so an unsettled
  /// database is never exposed to application requests.
  FencedOpen,
  /// No new jobs are accepted; a caller is settling (joining) the worker.
  Closing,
  /// A caller is spawning a replacement and waiting for its startup.
  Reopening,
  /// A close timed out: the detached thread still owns the connection until
  /// its completion is received from `detached_close`.
  Detached,
  /// A join was cancelled or panicked, so the old thread's exit is
  /// unconfirmed and its completion channel is gone. Spawning a second owner
  /// of the same SQLite file is never safe in this state, so a reopen is
  /// refused (SQLite's concurrent-handle/close rules).
  DetachedUnconfirmed,
  /// No live worker and no detached thread pending; a reopen may spawn.
  Closed,
}

/// Outcome of waiting for a detached DB worker thread to exit (`F2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachedWait {
  /// The worker is no longer detached (`Closed`, `Running`, or `FencedOpen`).
  Settled,
  /// The detached worker thread has exited and its `JoinHandle` is ready to be
  /// joined via [`DbWorker::close`] to confirm closure.
  ReadyToJoin,
  /// The detached worker thread is still running after the wait timeout.
  TimedOut,
  /// The worker is in `DetachedUnconfirmed` (join lost to panic); callers must
  /// never busy-loop or authorize exit.
  Unconfirmed,
}

/// Every mutable slot of one worker handle, shared through an `Arc`.
///
/// The `Arc` is what makes lifecycle transitions cancellation-safe: a
/// close/reopen hands its blocking join (or startup wait) task a clone of the
/// core, so dropping or aborting the outer async future at an `.await`
/// cannot strand the lifecycle in `Closing`/`Reopening` - the blocking task
/// keeps running and settles the state itself (see the RAII guards in
/// `handle/lifecycle.rs`).
///
/// Lock order: `lifecycle` first, then `last_close`, `sender`, `handle`,
/// `detached_close` and `spec`. Every transition that touches more than one of
/// those takes them in that order, so a close and a reopen are serialised by
/// the one lifecycle lock instead of interleaving on the individual slots.
struct WorkerCore {
  lifecycle: Mutex<LifecycleState>,
  /// Signalled whenever `lifecycle` changes or the worker thread exits, so a
  /// close/reopen or `Pending(DbWorkerDetached)` coordinator can await instead
  /// of polling. `Arc<Notify>` so the worker thread can hold a clone and wake
  /// waiters directly on exit with zero extra monitoring threads (`GC-H1`).
  lifecycle_changed: Arc<Notify>,
  /// Set to `true` by the worker thread's exit drop guard right before
  /// notifying `lifecycle_changed`, and reset to `false` on each spawn. Lets a
  /// `Pending(DbWorkerDetached)` waiter distinguish "detached thread still
  /// running" from "detached thread exited and its `JoinHandle` is ready to
  /// join" without losing a wakeup (`GC-H1`, `F2`).
  thread_exited: Arc<std::sync::atomic::AtomicBool>,
  /// Actual close result recorded by the blocking join task across all close,
  /// reopen, and detached-settlement paths, and cleared only after a
  /// successful reopen (`GC-H5`). Locked strictly after `lifecycle`.
  last_close: Mutex<Option<CloseResult>>,
  sender: Mutex<Option<mpsc::Sender<Job>>>,
  handle: Mutex<Option<WorkerThread>>,
  /// Retained `JoinHandle` and completion channel of a close that timed out
  /// (or a cancelled join/spawn). The detached thread still owns the
  /// connection until `handle.join()` confirms its exit, so a later close or
  /// reopen joins this `WorkerThread` instead of spawning a second owner.
  detached_close: Mutex<Option<WorkerThread>>,
  spec: Mutex<Option<WorkerSpec>>,
}

impl WorkerCore {
  fn new(spec: WorkerSpec) -> Arc<Self> {
    Arc::new(Self {
      lifecycle: Mutex::new(LifecycleState::Closed),
      lifecycle_changed: Arc::new(Notify::new()),
      thread_exited: Arc::new(std::sync::atomic::AtomicBool::new(false)),
      last_close: Mutex::new(None),
      sender: Mutex::new(None),
      handle: Mutex::new(None),
      detached_close: Mutex::new(None),
      spec: Mutex::new(Some(spec)),
    })
  }
}

/// Handle to the single DB worker thread. Clone the `Arc<DbWorker>` (or
/// share `&DbWorker`) to submit from many tasks; close it via
/// [`DbWorker::close`] (shared, reopenable) or consume it via
/// [`DbWorker::shutdown`].
pub struct DbWorker {
  core: Arc<WorkerCore>,
}

#[cfg(test)]
mod tests;
