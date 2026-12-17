use super::thread::{join_bounded, spawn_thread, wait_for_detached};
use super::{CloseResult, DbWorker, Job, WorkerSpec};
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;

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
      detached_close: Mutex::new(None),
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
    let (sender, handle, startup_rx, done_rx) = spawn_thread(spec);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some((handle, done_rx));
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
    let worker = self.handle.lock().ok().and_then(|mut g| g.take());
    if let Some((handle, _done)) = worker {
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
  /// the database. The detached thread's completion is remembered: a later
  /// close waits on it again instead of reporting the handle closed.
  pub async fn close(&self, deadline: Duration) -> CloseResult {
    let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
    drop(sender);
    let worker = self.handle.lock().ok().and_then(|mut guard| guard.take());
    let Some((handle, done)) = worker else {
      // No live worker. A previous close may have timed out, though: its
      // thread still owns the connection until it reports, so settle that
      // before claiming the handle is closed.
      return self.settle_detached_close(deadline).await;
    };
    match tokio::task::spawn_blocking(move || join_bounded(handle, done, deadline)).await {
      Ok((close, detached)) => {
        if let Some(done) = detached {
          self.restore_detached_close(done);
        }
        close
      }
      Err(_) => CloseResult {
        full_save: FullSaveResult::failure("database worker shutdown task failed"),
        closed: false,
      },
    }
  }

  /// Takes the pending detached-close channel, if a close timed out earlier.
  fn take_detached_close(&self) -> Option<std::sync::mpsc::Receiver<FullSaveResult>> {
    self
      .detached_close
      .lock()
      .ok()
      .and_then(|mut guard| guard.take())
  }

  /// Puts a still-running detached-close channel back after a timeout.
  fn restore_detached_close(&self, done: std::sync::mpsc::Receiver<FullSaveResult>) {
    if let Ok(mut guard) = self.detached_close.lock() {
      *guard = Some(done);
    }
  }

  /// Waits at most `deadline` for a close that timed out earlier. Reports a
  /// finished close when nothing is pending; on timeout the channel goes
  /// back and `closed` is false, so a caller never mistakes a detached,
  /// still-running thread for a released file handle.
  async fn settle_detached_close(&self, deadline: Duration) -> CloseResult {
    let Some(done) = self.take_detached_close() else {
      return CloseResult {
        full_save: FullSaveResult::success(),
        closed: true,
      };
    };
    match tokio::task::spawn_blocking(move || wait_for_detached(done, deadline)).await {
      Ok((close, still_running)) => {
        if let Some(done) = still_running {
          self.restore_detached_close(done);
        }
        close
      }
      Err(_) => CloseResult {
        full_save: FullSaveResult::failure("database worker shutdown task failed"),
        closed: false,
      },
    }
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
    let worker = self.handle.lock().ok().and_then(|mut guard| guard.take());
    if let Some((handle, done)) = worker {
      return join_bounded(handle, done, deadline).0.full_save;
    }
    // A previous close timed out: wait for that thread too, bounded.
    let detached = self
      .detached_close
      .lock()
      .ok()
      .and_then(|mut guard| guard.take());
    match detached {
      Some(done) => wait_for_detached(done, deadline).0.full_save,
      None => FullSaveResult::success(),
    }
  }

  /// Reopens a closed handle on the same database path: spawns a new worker
  /// thread and waits for startup, exactly as Bun's `initDatabase(dataDir)`
  /// after `closeDatabase()`. An open worker is closed first (Bun's
  /// `initDatabase` also replaces an existing singleton).
  ///
  /// A close that does not finish within `close_deadline` is a hard error:
  /// the detached thread still owns the connection, so spawning a second
  /// owner (or letting a restore move the file) would break the
  /// single-owner-connection invariant. That detached thread is remembered,
  /// so every later reopen keeps refusing until it reports finished. The
  /// handle is left closed.
  ///
  /// Returns the startup error unchanged when the database cannot be
  /// opened or verified; the handle is left closed in that case, so a
  /// caller can never mistake a failed reopen for a served database.
  pub async fn reopen(&self, close_deadline: Duration) -> Result<()> {
    // An earlier close may have timed out: wait for that thread to report
    // before spawning a replacement that would open the same file.
    let settled = self.settle_detached_close(close_deadline).await;
    if !settled.closed {
      let detail = settled
        .full_save
        .detail
        .unwrap_or_else(|| "no detail".to_string());
      return Err(CoreError::WorkerNotClosed(format!(
        "a previous close did not finish within {}ms ({detail}); refusing to reopen",
        close_deadline.as_millis()
      )));
    }
    let running = self
      .handle
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false);
    if running {
      let close = self.close(close_deadline).await;
      if !close.closed {
        let detail = close
          .full_save
          .detail
          .unwrap_or_else(|| "no detail".to_string());
        return Err(CoreError::WorkerNotClosed(format!(
          "close did not finish within {}ms ({detail}); refusing to reopen",
          close_deadline.as_millis()
        )));
      }
    }
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx, done_rx) = spawn_thread(spec);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some((handle, done_rx));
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
