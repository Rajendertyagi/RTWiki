use super::{CloseResult, DbWorker, Job, OpenMode, WorkerSpec, DB_WORKER_QUEUE_CAPACITY};
use crate::core::config::SHUTDOWN_FULL_SAVE_TIMEOUT_MS;
use crate::core::db::admission::{admit_connection, admit_database, AdmissionPolicy};
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::db::migrations::run_migrations;
use crate::core::db::pragmas::{apply_pragmas, check_integrity};
use crate::core::error::{CoreError, Result};
use crate::core::panic_payload_message;
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

/// Unwind-safe drop guard installed at the very top of the DB worker thread
/// closure (`GC-H1`). Marks `thread_exited` and notifies `lifecycle_changed`
/// after `conn` and `done_tx` drop — covering normal exit, startup failure,
/// and early panics before the command loop with zero extra monitoring threads.
struct WorkerExitNotify {
  lifecycle_changed: Arc<Notify>,
  thread_exited: Arc<AtomicBool>,
}

impl Drop for WorkerExitNotify {
  fn drop(&mut self) {
    self.thread_exited.store(true, Ordering::Release);
    self.lifecycle_changed.notify_waiters();
  }
}

/// Spawns the worker thread. The thread owns its connection, drains the job
/// queue until every sender is dropped, then runs the bounded full save and
/// closes.
pub(super) fn spawn_thread(
  spec: WorkerSpec,
  open_mode: OpenMode,
  lifecycle_changed: Arc<Notify>,
  thread_exited: Arc<AtomicBool>,
) -> (
  mpsc::Sender<Job>,
  std::thread::JoinHandle<FullSaveResult>,
  std::sync::mpsc::Receiver<Result<()>>,
  std::sync::mpsc::Receiver<FullSaveResult>,
) {
  let WorkerSpec { db_path, logger } = spec;
  thread_exited.store(false, Ordering::Release);
  let (sender, mut receiver) = mpsc::channel::<Job>(DB_WORKER_QUEUE_CAPACITY);
  let (startup_tx, startup_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
  let (done_tx, done_rx) = std::sync::mpsc::channel::<FullSaveResult>();
  let thread_logger = logger;
  let handle = std::thread::spawn(move || -> FullSaveResult {
    // Declared first so it drops LAST — after `conn`, `startup_tx`, and
    // `done_tx` — on every exit path (normal close, startup error, or panic).
    let _exit_notify = WorkerExitNotify {
      lifecycle_changed,
      thread_exited,
    };
    let done_tx = done_tx;
    // --- Startup, on this thread, in bootstrap order ---
    let startup: Result<Connection> = (|| {
      match open_mode {
        OpenMode::CreateOrOpen => {
          admit_database(&db_path, AdmissionPolicy::CreateOrOpen)?;
        }
        OpenMode::CreateOrOpenPreAdmitted => {}
        OpenMode::OpenExisting => {
          admit_database(&db_path, AdmissionPolicy::ExistingBaselineOnly)?;
        }
      }
      let mut conn = match open_mode {
        OpenMode::CreateOrOpen | OpenMode::CreateOrOpenPreAdmitted => {
          if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
              std::fs::create_dir_all(parent)?;
            }
          }
          Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
              | OpenFlags::SQLITE_OPEN_CREATE
              | OpenFlags::SQLITE_OPEN_NO_MUTEX,
          )?
        }
        OpenMode::OpenExisting => Connection::open_with_flags(
          &db_path,
          OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?,
      };
      // Re-verify admission on the live handle before `apply_pragmas()` or
      // `run_migrations()` so `CreateOrOpenPreAdmitted` closes the handoff
      // window between dropping `StartupInspectionSession` and opening
      // `DbWorker` with zero extra database copies (`A12`).
      if matches!(open_mode, OpenMode::CreateOrOpenPreAdmitted) {
        admit_connection(&conn, AdmissionPolicy::CreateOrOpen)?;
      }
      // Prepared-statement cache: the default capacity (16) is smaller
      // than the pages slice's hot set alone (page get/list/update,
      // search upsert, link reads/writes, structure-version reads, and
      // the dynamic list/update shapes), so statements would be evicted
      // and re-prepared constantly. 64 entries is bounded to a few
      // hundred KiB and covers every slice's steady state.
      conn.set_prepared_statement_cache_capacity(64);
      let pragmas = apply_pragmas(&conn)?;
      if !pragmas.storage_stale.is_empty() {
        thread_logger.warn(
          "Storage settings could not be fully applied to this database",
          &[
            ("event", json!("db_storage_pragmas_stale")),
            ("pragmas", json!(pragmas.storage_stale.join(","))),
          ],
        );
      }
      if !pragmas.connection_mismatches.is_empty() {
        thread_logger.warn(
          "Connection settings did not read back as applied",
          &[
            ("event", json!("db_connection_pragmas_stale")),
            ("pragmas", json!(pragmas.connection_mismatches.join("; "))),
          ],
        );
      }
      thread_logger.info(
        "Database connection established",
        &[("event", json!("db_init"))],
      );
      run_migrations(&mut conn, thread_logger.as_ref())?;
      // Verify the latest migration history and latest reference schema after
      // applying pending migrations before allowing normal application work.
      if let Err(err) = admit_connection(&conn, AdmissionPolicy::ExistingBaselineOnly) {
        thread_logger.error(
          "Post-migration schema verification failed",
          &[
            ("event", json!("db_schema_verify")),
            ("error", json!(err.to_string())),
          ],
        );
        return Err(err);
      }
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
    // Each job is contained: a panic must not take the worker (and every
    // later request) down with it.
    ensure_panic_location_hook();
    while let Some(job) = receiver.blocking_recv() {
      // Mark the thread while the job runs so the shell panic hook can tell a
      // contained worker panic from an unhandled one. Cleared after the catch
      // returns, whether the job completed or panicked, so a later panic on
      // this thread is reported normally.
      crate::core::set_panic_contained(true);
      let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut conn)));
      crate::core::set_panic_contained(false);
      if let Err(payload) = outcome {
        let location = take_panic_location().unwrap_or_else(|| "unknown location".to_string());
        let message = panic_payload_message(payload.as_ref());
        // A panicked job may have left a transaction open; roll it back so
        // the next job starts from a clean connection state.
        let rolled_back = if conn.is_autocommit() {
          None
        } else {
          Some(conn.execute_batch("ROLLBACK").is_ok())
        };
        thread_logger.error(
          "Database job panicked; the worker continues serving",
          &[
            ("event", json!("db_job_panicked")),
            ("payload", json!(message)),
            ("location", json!(location)),
            ("rolledBack", json!(rolled_back)),
          ],
        );
      }
    }

    // --- Shutdown: bounded full save, then close even on failure ---
    // Refresh the query planner's statistics for this long-lived connection
    // before the final checkpoint. Bounded by a short busy timeout (optimize
    // may need a write lock for its stat tables) and non-fatal: a failure is
    // logged and the checkpoint still runs with its own shutdown timeout.
    // The connection's configured timeout is read first and restored after.
    let configured_busy: i64 = conn
      .pragma_query_value(None, "busy_timeout", |row| row.get(0))
      .unwrap_or(0);
    let _ = conn.busy_timeout(Duration::from_millis(250));
    if let Err(err) = conn.execute_batch("PRAGMA optimize") {
      thread_logger.warn(
        "PRAGMA optimize failed before shutdown",
        &[
          ("event", json!("db_optimize_failed")),
          ("error", json!(err.to_string())),
        ],
      );
    }
    let _ = conn.busy_timeout(Duration::from_millis(configured_busy.max(0) as u64));
    let result = full_save_to_main_file(&conn, SHUTDOWN_FULL_SAVE_TIMEOUT_MS);
    if !result.ok {
      thread_logger.error(
        "Database full save failed",
        &[
          ("event", json!("db_full_save_failed")),
          (
            "detail",
            json!(result
              .detail
              .clone()
              .unwrap_or_else(|| "unknown".to_string())),
          ),
        ],
      );
    }
    drop(conn);
    let _ = done_tx.send(result.clone());
    result
  });

  (sender, handle, startup_rx, done_rx)
}

/// A bounded wait for a worker thread: the close outcome, plus the retained
/// [`WorkerThread`](super::WorkerThread) (`JoinHandle` + completion channel)
/// when it did not finish in time. Closure is confirmed only after
/// `handle.join()` completes; on timeout both the handle and channel are
/// returned intact so a later close can join the thread (`F2`).
pub(super) type BoundedJoin = (CloseResult, Option<super::WorkerThread>);

/// The shared timeout outcome: the thread is detached and still running.
fn close_timed_out(deadline: Duration) -> CloseResult {
  CloseResult {
    full_save: FullSaveResult::failure(format!(
      "database worker did not shut down within {}ms",
      deadline.as_millis()
    )),
    closed: false,
  }
}

/// Waits for the worker thread at most `deadline`, returning whether it
/// finished. Waiting uses the thread's own completion channel, so no polling
/// is needed. Closure is confirmed strictly by `handle.join()`. On timeout
/// the full `(handle, done)` pair is returned so the thread is never detached
/// without a retained join handle (`F2`).
pub(super) fn join_bounded(
  handle: std::thread::JoinHandle<FullSaveResult>,
  done: std::sync::mpsc::Receiver<FullSaveResult>,
  deadline: Duration,
) -> BoundedJoin {
  match done.recv_timeout(deadline) {
    Ok(reported_save) => match handle.join() {
      Ok(returned_save) => {
        let full_save = if reported_save.ok {
          returned_save
        } else {
          reported_save
        };
        (
          CloseResult {
            full_save,
            closed: true,
          },
          None,
        )
      }
      Err(payload) => (
        CloseResult {
          full_save: FullSaveResult::failure(format!(
            "database worker thread panicked during shutdown: {}",
            panic_payload_message(payload.as_ref())
          )),
          closed: true,
        },
        None,
      ),
    },
    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
      (close_timed_out(deadline), Some((handle, done)))
    }
    // The thread died before reporting (startup failure or a panic): join it
    // to confirm termination and classify the actual join result (`F2`).
    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
      let full_save = match handle.join() {
        Ok(returned_save) => returned_save,
        Err(payload) => FullSaveResult::failure(format!(
          "database worker thread panicked during shutdown: {}",
          panic_payload_message(payload.as_ref())
        )),
      };
      (
        CloseResult {
          full_save,
          closed: true,
        },
        None,
      )
    }
  }
}

thread_local! {
  /// Location of the most recent panic on this thread, filled by the chained
  /// panic hook installed for the worker.
  static LAST_PANIC_LOCATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Installs (once per process) a panic hook that records the panic location
/// per thread and then delegates to the previous hook. `catch_unwind` only
/// hands back the payload; this is how the location reaches the log line
/// without disturbing other threads' panic output.
fn ensure_panic_location_hook() {
  static INSTALLED: OnceLock<()> = OnceLock::new();
  INSTALLED.get_or_init(|| {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
      if let Some(location) = info.location() {
        let location = format!(
          "{}:{}:{}",
          location.file(),
          location.line(),
          location.column()
        );
        let _ = LAST_PANIC_LOCATION.try_with(|slot| {
          if let Ok(mut slot) = slot.try_borrow_mut() {
            *slot = Some(location);
          }
        });
      }
      previous(info);
    }));
  });
}

fn take_panic_location() -> Option<String> {
  LAST_PANIC_LOCATION.with(|slot| slot.borrow_mut().take())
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
    if let Ok(mut guard) = self.core.sender.lock() {
      let _ = guard.take();
    }
  }
}
