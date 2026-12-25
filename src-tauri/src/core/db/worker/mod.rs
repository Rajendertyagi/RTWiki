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
  OpenExisting,
}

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

/// Every mutable slot of one worker handle, shared through an `Arc`.
///
/// The `Arc` is what makes lifecycle transitions cancellation-safe: a
/// close/reopen hands its blocking join (or startup wait) task a clone of the
/// core, so dropping or aborting the outer async future at an `.await`
/// cannot strand the lifecycle in `Closing`/`Reopening` - the blocking task
/// keeps running and settles the state itself (see the RAII guards in
/// `handle.rs`).
///
/// Lock order: `lifecycle` first, then `sender`, `handle`, `detached_close`
/// and `spec`. Every transition that touches more than one of those takes
/// them in that order, so a close and a reopen are serialised by the one
/// lifecycle lock instead of interleaving on the individual slots.
struct WorkerCore {
  lifecycle: Mutex<LifecycleState>,
  /// Signalled whenever `lifecycle` changes, so a close/reopen that has to
  /// wait for another transition can await instead of polling. `Notify`
  /// rather than `Condvar`: the waiters are async, and blocking a Tokio
  /// worker thread on a condition variable would starve the runtime.
  lifecycle_changed: Notify,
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

impl WorkerCore {
  fn new(spec: WorkerSpec) -> Arc<Self> {
    Arc::new(Self {
      lifecycle: Mutex::new(LifecycleState::Closed),
      lifecycle_changed: Notify::new(),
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
mod tests {
  use super::*;
  use crate::core::error::{CoreError, Result};
  use crate::core::logging::create_console_logger;
  use std::path::PathBuf;
  use std::sync::Arc;
  use std::time::{Duration, Instant};

  fn temp_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-worker-test-{label}-{}",
      uuid::Uuid::new_v4()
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

  /// A submit that loses the race with a close must be refused with the
  /// typed shutdown error, not queued behind the closing worker.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn submit_during_a_close_is_refused_with_the_typed_shutdown_error() {
    let dir = temp_root("closing");
    let worker = Arc::new(start_worker(&dir).await);

    // Hold the worker in one job so the close below cannot finish.
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let held = {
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
    tokio::time::sleep(Duration::from_millis(100)).await;

    let closer = {
      let worker = worker.clone();
      tokio::spawn(async move { worker.close(Duration::from_secs(10)).await })
    };
    // Wait until the close owns the lifecycle (state Closing), deterministically.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.is_shutdown() {
      assert!(Instant::now() < deadline, "the close never began");
      tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let refused = worker.submit(|_| Ok(())).await;
    assert!(
      matches!(refused, Err(CoreError::WorkerShutdown)),
      "submit during Closing must be the typed shutdown error: {refused:?}"
    );

    release_tx.send(()).expect("release the held job");
    held.await.expect("held task joins").expect("held job ok");
    let close = closer.await.expect("close task joins");
    assert!(close.closed, "the close settles: {close:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Two threads race close and reopen: the lifecycle serialises them, so the
  /// handle ends in exactly one consistent state - a serving worker or a
  /// closed one, never both and never a second live owner.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn racing_close_and_reopen_never_leaves_a_second_live_worker() {
    let dir = temp_root("race");
    let worker = Arc::new(start_worker(&dir).await);

    for round in 0..5 {
      let closer = {
        let worker = worker.clone();
        tokio::spawn(async move { worker.close(Duration::from_secs(10)).await })
      };
      let reopener = {
        let worker = worker.clone();
        tokio::spawn(async move { worker.reopen(Duration::from_secs(10)).await })
      };
      let close_result = closer.await.expect("close task joins");
      let reopen_result = reopener.await.expect("reopen task joins");
      assert!(
        close_result.closed,
        "round {round}: the racing close settles: {close_result:?}"
      );

      // Exactly one of the two consistent outcomes: the reopen won the last
      // transition (one serving worker) or it was refused and the handle is
      // closed (no serving worker). Never a handle that serves while a close
      // is still joining an older worker.
      match reopen_result {
        Ok(()) => {
          // Reopen finished first, but the racing close may legitimately have
          // closed the new worker afterwards: the probe either serves (1) or
          // observes a shut-down worker. No other error is acceptable.
          match worker
            .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
            .await
          {
            Ok(value) => assert_eq!(value, 1, "round {round}"),
            Err(err) => assert!(
              matches!(err, CoreError::WorkerShutdown),
              "round {round}: unexpected probe error: {err:?}"
            ),
          }
        }
        Err(err) => {
          assert!(
            matches!(err, CoreError::WorkerNotClosed(_)),
            "round {round}: unexpected reopen error: {err:?}"
          );
          assert!(
            matches!(
              worker.submit(|_| Ok(())).await,
              Err(CoreError::WorkerShutdown)
            ),
            "round {round}: a refused reopen leaves no submit path"
          );
        }
      }

      let final_close = worker.close(Duration::from_secs(10)).await;
      assert!(
        final_close.closed,
        "round {round}: the final close settles: {final_close:?}"
      );
      assert!(
        matches!(
          worker.submit(|_| Ok(())).await,
          Err(CoreError::WorkerShutdown)
        ),
        "round {round}: nothing is accepted after the final close"
      );
    }

    // No second worker outlives the races: on Windows an open SQLite
    // connection keeps the database file undeletable, so a successful rename
    // proves the single owner released every handle.
    let database = dir.join("rtwiki.sqlite");
    let moved = dir.join("rtwiki.released.sqlite");
    std::fs::rename(&database, &moved)
      .expect("no worker may still hold the database file open after the final close");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Two callers settling the same detached close: the one that takes the
  /// completion channel must claim the lifecycle (`Closing`), so the other
  /// waits instead of concluding the channel was lost and bricking the handle.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn two_callers_settling_a_detached_close_do_not_brick_the_handle() {
    let dir = temp_root("detached-race");
    let worker = Arc::new(start_worker(&dir).await);

    // Create a real detached close: hold the worker in a job past a tiny deadline.
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let held = {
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
    tokio::time::sleep(Duration::from_millis(100)).await;
    let first = worker.close(Duration::from_millis(10)).await;
    assert!(!first.closed, "the held job outlives the deadline");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Detached
    );

    let closer = {
      let worker = worker.clone();
      tokio::spawn(async move { worker.close(Duration::from_millis(50)).await })
    };
    let reopener = {
      let worker = worker.clone();
      tokio::spawn(async move { worker.reopen(Duration::from_millis(50)).await })
    };
    release_tx.send(()).expect("release the held job");
    let _ = held.await.expect("held task joins");
    let _ = closer.await.expect("closer joins");
    let _ = reopener.await.expect("reopener joins");

    // Neither caller may have concluded the channel was lost: a later reopen works.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("the handle is not bricked by a concurrent settlement");
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A cancelled startup wait (runtime shutdown) must not strand the
  /// lifecycle in `Reopening`: the slot is settled as detached, so a later
  /// close still waits for the worker thread instead of being blocked
  /// forever. This reproduces the exact state `spawn_and_wait_async` leaves
  /// when its `spawn_blocking` join fails, then drives the settle directly.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_cancelled_startup_wait_settles_the_lifecycle_instead_of_stranding_it() {
    let dir = temp_root("cancelled");
    let worker = start_worker(&dir).await;
    {
      let mut state = worker.core.lifecycle.lock().expect("lifecycle");
      assert_eq!(*state, LifecycleState::Running);
      // The state a reopen owns while its startup wait is in flight.
      *state = LifecycleState::Reopening;
    }

    worker.core.settle_cancelled_spawn();

    {
      let state = worker.core.lifecycle.lock().expect("lifecycle");
      assert_eq!(
        *state,
        LifecycleState::Detached,
        "a live worker is detached, never stranded in Reopening"
      );
    }

    // The completion channel was kept: the close waits for the detached
    // thread and reports it closed (a later close/reopen is not blocked).
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "the detached worker settles: {close:?}");

    // The handle serves again afterwards.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after the settle");
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the reopened worker serves");
    assert_eq!(probe, 1);
    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(final_close.closed);

    // With no worker left in the slot, the same settle records Closed.
    {
      let mut state = worker.core.lifecycle.lock().expect("lifecycle");
      assert_eq!(*state, LifecycleState::Closed);
      *state = LifecycleState::Reopening;
    }
    worker.core.settle_cancelled_spawn();
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Closed
    );

    let _ = std::fs::remove_dir_all(&dir);
  }

  /// `wait_for_lifecycle_change` registers its notification interest before
  /// reading `core.lifecycle`, so it observes both an already-satisfied state
  /// and a concurrent transition with zero polling delay.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn wait_for_lifecycle_change_observes_immediate_and_concurrent_transitions() {
    let dir = temp_root("lifecycle-wait");
    let worker = Arc::new(start_worker(&dir).await);

    // Already Running -> returns true immediately.
    assert!(
      worker
        .wait_for_lifecycle_change(Duration::from_millis(50), |state| {
          state == LifecycleState::Running
        })
        .await
    );

    // Not Closed yet -> times out cleanly.
    assert!(
      !worker
        .wait_for_lifecycle_change(Duration::from_millis(20), |state| {
          state == LifecycleState::Closed
        })
        .await
    );

    // Concurrent close -> waiter wakes as soon as lifecycle transitions to Closed.
    let waiter = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move {
        worker
          .wait_for_lifecycle_change(Duration::from_secs(5), |state| {
            state == LifecycleState::Closed
          })
          .await
      })
    };
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed);
    assert!(waiter.await.expect("waiter joins"));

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
