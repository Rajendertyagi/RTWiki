use super::thread::{join_bounded, spawn_thread, wait_for_detached};
use super::{CloseResult, DbWorker, Job, LifecycleState, WorkerSpec, WorkerThread};
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// The step a lifecycle owner takes after deciding a transition under the
/// lifecycle lock. Deciding and acting are separate so no lock is held across
/// an `.await`: the state written by the decision (e.g. `Closing`) keeps every
/// other caller out until the owner records the settled state.
enum Transition {
  /// Nothing left to settle; the handle is closed.
  Closed,
  /// Join this worker thread, bounded by the caller's deadline.
  Join(WorkerThread),
  /// Wait for a close that timed out earlier.
  SettleDetached(std::sync::mpsc::Receiver<FullSaveResult>),
  /// Spawn a replacement worker (reopen only).
  Spawn,
  /// Another transition is in progress; wait for the lifecycle to change.
  Wait,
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
      lifecycle: Mutex::new(LifecycleState::Closed),
      lifecycle_changed: std::sync::Condvar::new(),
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

  fn lock_lifecycle(&self) -> Result<MutexGuard<'_, LifecycleState>> {
    self.lifecycle.lock().map_err(|_| CoreError::WorkerShutdown)
  }

  /// Records the settled state of a spawn attempt and wakes anyone waiting.
  fn settle_lifecycle(&self, next: LifecycleState) {
    match self.lifecycle.lock() {
      Ok(mut state) => *state = next,
      Err(poisoned) => *poisoned.into_inner() = next,
    }
    self.lifecycle_changed.notify_all();
  }

  /// Spawns a worker thread from the stored spec and installs its slots. The
  /// caller must own the lifecycle in `Reopening`.
  fn spawn_from_spec(&self) -> Result<std::sync::mpsc::Receiver<Result<()>>> {
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx, done_rx) = spawn_thread(spec);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some((handle, done_rx));
    Ok(startup_rx)
  }

  /// Starts a fresh worker thread from the stored spec and waits for its
  /// startup to report (open → pragmas → migrations → integrity check).
  fn spawn_and_wait_blocking(&self) -> Result<()> {
    {
      let mut state = self.lock_lifecycle()?;
      if !matches!(*state, LifecycleState::Closed) {
        return Err(CoreError::WorkerShutdown);
      }
      *state = LifecycleState::Reopening;
    }
    let startup_rx = match self.spawn_from_spec() {
      Ok(rx) => rx,
      Err(err) => {
        self.settle_lifecycle(LifecycleState::Closed);
        return Err(err);
      }
    };
    match startup_rx.recv() {
      Ok(Ok(())) => {
        self.settle_lifecycle(LifecycleState::Running);
        Ok(())
      }
      Ok(Err(err)) => {
        self.abandon_failed_start();
        self.settle_lifecycle(LifecycleState::Closed);
        Err(err)
      }
      Err(_) => {
        self.abandon_failed_start();
        self.settle_lifecycle(LifecycleState::Closed);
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
  /// [`CoreError::WorkerShutdown`] — it never panics. A submit that races a
  /// close is either admitted before the close takes the lifecycle (and its
  /// job is drained by that close) or refused with the typed error.
  pub async fn submit<F, T>(&self, f: F) -> Result<T>
  where
    F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    T: Send + 'static,
  {
    let sender = {
      let state = self.lock_lifecycle()?;
      if !matches!(*state, LifecycleState::Running) {
        return Err(CoreError::WorkerShutdown);
      }
      let guard = self.sender.lock().map_err(|_| CoreError::WorkerShutdown)?;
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
    if let Ok(state) = self.lifecycle.lock() {
      // Only a running worker has a sender to take; during a transition the
      // owner already stopped admission.
      if matches!(*state, LifecycleState::Running) {
        if let Ok(mut guard) = self.sender.lock() {
          let _ = guard.take();
        }
      }
    }
  }

  /// The database file this worker owns. The spec is kept after a close so a
  /// reopen reuses it, so this is also the path a closed handle will reopen.
  /// Callers that need their own short-lived connection (a backup's
  /// `VACUUM INTO`) take it from here instead of re-deriving it from a
  /// directory.
  pub fn database_path(&self) -> Option<PathBuf> {
    self
      .spec
      .lock()
      .ok()
      .and_then(|guard| guard.as_ref().map(|spec| spec.db_path.clone()))
  }

  /// True once shutdown has begun (no further jobs are accepted).
  pub fn is_shutdown(&self) -> bool {
    let Ok(state) = self.lifecycle.lock() else {
      return true;
    };
    if !matches!(*state, LifecycleState::Running) {
      return true;
    }
    self.sender.lock().map(|g| g.is_none()).unwrap_or(true)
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
  ///
  /// Concurrent closes/reopens are serialised by the lifecycle state: a
  /// close that finds another transition in progress waits for it (bounded
  /// by `deadline`) instead of racing it.
  pub async fn close(&self, deadline: Duration) -> CloseResult {
    let started = Instant::now();
    loop {
      let transition = match self.decide_close(started, deadline) {
        Ok(transition) => transition,
        Err(close) => return close,
      };
      match transition {
        Transition::Closed => {
          return CloseResult {
            full_save: FullSaveResult::success(),
            closed: true,
          };
        }
        Transition::Join((handle, done)) => {
          // Whatever was left of the deadline after waiting for another
          // transition is what this join may use: the whole call stays bounded.
          let remaining = deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          return match tokio::task::spawn_blocking(move || join_bounded(handle, done, remaining))
            .await
          {
            Ok((close, detached)) => {
              self.settle_after_join(detached);
              close
            }
            Err(_) => CloseResult {
              full_save: FullSaveResult::failure("database worker shutdown task failed"),
              closed: false,
            },
          };
        }
        Transition::SettleDetached(done) => {
          let remaining = deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          return match tokio::task::spawn_blocking(move || wait_for_detached(done, remaining)).await
          {
            Ok((close, still_running)) => {
              self.settle_after_join(still_running);
              close
            }
            Err(_) => CloseResult {
              full_save: FullSaveResult::failure("database worker shutdown task failed"),
              closed: false,
            },
          };
        }
        Transition::Spawn => unreachable!("close never spawns a worker"),
        Transition::Wait => continue,
      }
    }
  }

  /// Decides the next close step under the lifecycle lock:
  /// `Ok(Transition)` to act on it, `Err(CloseResult)` when the deadline left
  /// no time to wait, or a poisoned lifecycle.
  fn decide_close(
    &self,
    started: Instant,
    deadline: Duration,
  ) -> std::result::Result<Transition, CloseResult> {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(_) => {
        return Err(CloseResult {
          full_save: FullSaveResult::failure("database worker lifecycle lock poisoned"),
          closed: false,
        })
      }
    };
    match *state {
      LifecycleState::Closed => Ok(Transition::Closed),
      LifecycleState::Detached => match self.take_detached_close() {
        Some(done) => Ok(Transition::SettleDetached(done)),
        None => {
          // Detached always keeps the completion channel; a missing one
          // means the thread is gone, so the slot is closed.
          *state = LifecycleState::Closed;
          self.lifecycle_changed.notify_all();
          Ok(Transition::Closed)
        }
      },
      LifecycleState::Running => {
        *state = LifecycleState::Closing;
        let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
        drop(sender);
        match self.handle.lock().ok().and_then(|mut guard| guard.take()) {
          Some(worker) => Ok(Transition::Join(worker)),
          None => {
            *state = LifecycleState::Closed;
            self.lifecycle_changed.notify_all();
            Ok(Transition::Closed)
          }
        }
      }
      LifecycleState::Closing | LifecycleState::Reopening => {
        let remaining = deadline
          .checked_sub(started.elapsed())
          .unwrap_or(Duration::ZERO);
        if remaining.is_zero() {
          return Err(CloseResult {
            full_save: FullSaveResult::failure(format!(
              "database worker lifecycle transition did not finish within {}ms",
              deadline.as_millis()
            )),
            closed: false,
          });
        }
        let _ = self.lifecycle_changed.wait_timeout(state, remaining);
        Ok(Transition::Wait)
      }
    }
  }

  /// Records the outcome of a bounded join: a detached thread keeps its
  /// completion channel for a later close/reopen, a finished one is closed.
  fn settle_after_join(&self, detached: Option<std::sync::mpsc::Receiver<FullSaveResult>>) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    match detached {
      Some(done) => {
        self.restore_detached_close(done);
        *state = LifecycleState::Detached;
      }
      None => *state = LifecycleState::Closed,
    }
    self.lifecycle_changed.notify_all();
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

  /// Bounded shutdown of a consumed handle ([`DbWorker::close`] then
  /// drop). Returns the checkpoint result (busy is a reported failure,
  /// not an error and not a hang).
  pub async fn shutdown(self, deadline: Duration) -> FullSaveResult {
    self.close(deadline).await.full_save
  }

  /// Synchronous bounded shutdown (see [`DbWorker::shutdown`]).
  pub fn shutdown_blocking(self, deadline: Duration) -> FullSaveResult {
    // The handle is consumed, so no other caller can race this: taking the
    // slots directly needs no lifecycle transition.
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
  /// `initDatabase` also replaces an existing singleton), and a close already
  /// in flight is waited for (bounded by `close_deadline`) before anything is
  /// spawned, so two workers can never own the same database file.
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
    let started = Instant::now();
    loop {
      match self.decide_reopen(started, close_deadline)? {
        Transition::Join((handle, done)) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let (close, detached) =
            tokio::task::spawn_blocking(move || join_bounded(handle, done, remaining))
              .await
              .map_err(|_| CoreError::WorkerShutdown)?;
          self.settle_after_join(detached);
          if !close.closed {
            return Err(CoreError::WorkerNotClosed(format!(
              "close did not finish within {}ms ({}); refusing to reopen",
              close_deadline.as_millis(),
              close
                .full_save
                .detail
                .unwrap_or_else(|| "no detail".to_string())
            )));
          }
        }
        Transition::SettleDetached(done) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let (close, still_running) =
            tokio::task::spawn_blocking(move || wait_for_detached(done, remaining))
              .await
              .map_err(|_| CoreError::WorkerShutdown)?;
          self.settle_after_join(still_running);
          if !close.closed {
            return Err(CoreError::WorkerNotClosed(format!(
              "a previous close did not finish within {}ms ({}); refusing to reopen",
              close_deadline.as_millis(),
              close
                .full_save
                .detail
                .unwrap_or_else(|| "no detail".to_string())
            )));
          }
        }
        Transition::Spawn => return self.spawn_and_wait_async().await,
        Transition::Closed => unreachable!("reopen never reports closed without spawning"),
        Transition::Wait => continue,
      }
    }
  }

  /// Decides the next reopen step under the lifecycle lock. Only `Spawn`
  /// leaves the lifecycle in `Reopening`; every other return either waits or
  /// has already settled back to `Closed`/`Detached`.
  fn decide_reopen(&self, started: Instant, close_deadline: Duration) -> Result<Transition> {
    let mut state = self.lock_lifecycle()?;
    match *state {
      LifecycleState::Running => {
        *state = LifecycleState::Closing;
        let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
        drop(sender);
        match self.handle.lock().ok().and_then(|mut guard| guard.take()) {
          Some(worker) => Ok(Transition::Join(worker)),
          None => {
            *state = LifecycleState::Closed;
            self.lifecycle_changed.notify_all();
            Ok(Transition::Spawn)
          }
        }
      }
      LifecycleState::Detached => match self.take_detached_close() {
        Some(done) => Ok(Transition::SettleDetached(done)),
        None => {
          *state = LifecycleState::Closed;
          self.lifecycle_changed.notify_all();
          Ok(Transition::Spawn)
        }
      },
      LifecycleState::Closed => {
        *state = LifecycleState::Reopening;
        Ok(Transition::Spawn)
      }
      LifecycleState::Closing | LifecycleState::Reopening => {
        let remaining = close_deadline
          .checked_sub(started.elapsed())
          .unwrap_or(Duration::ZERO);
        if remaining.is_zero() {
          return Err(CoreError::WorkerNotClosed(format!(
            "another database worker lifecycle transition did not finish within {}ms; refusing to reopen",
            close_deadline.as_millis()
          )));
        }
        let _ = self.lifecycle_changed.wait_timeout(state, remaining);
        Ok(Transition::Wait)
      }
    }
  }

  /// Spawns and waits for startup while owning the lifecycle in `Reopening`.
  async fn spawn_and_wait_async(&self) -> Result<()> {
    let startup_rx = match self.spawn_from_spec() {
      Ok(rx) => rx,
      Err(err) => {
        self.settle_lifecycle(LifecycleState::Closed);
        return Err(err);
      }
    };
    let startup = tokio::task::spawn_blocking(move || startup_rx.recv())
      .await
      .map_err(|_| CoreError::WorkerShutdown);
    match startup {
      Ok(Ok(Ok(()))) => {
        self.settle_lifecycle(LifecycleState::Running);
        Ok(())
      }
      Ok(Ok(Err(err))) => {
        self.abandon_failed_start();
        self.settle_lifecycle(LifecycleState::Closed);
        Err(err)
      }
      Ok(Err(_)) => {
        self.abandon_failed_start();
        self.settle_lifecycle(LifecycleState::Closed);
        Err(CoreError::WorkerShutdown)
      }
      Err(err) => {
        // The startup wait itself was cancelled (runtime shutting down) or
        // panicked. The spawned thread may still own the connection, so the
        // lifecycle is settled as detached (or closed) instead of being
        // stranded in Reopening, which would block every later close/reopen.
        self.settle_cancelled_spawn();
        Err(err)
      }
    }
  }

  /// Settles the lifecycle after the startup wait was cancelled or panicked.
  /// The worker thread was already spawned, so it may still own the
  /// connection: admission is stopped, its completion channel is kept for a
  /// later close/reopen (exactly like a timed-out close) and the state
  /// becomes `Detached`. With no thread left in the slot the state is
  /// `Closed`. Either way the state is written under the lifecycle lock and
  /// waiters are notified, so `Reopening` is never left behind.
  pub(super) fn settle_cancelled_spawn(&self) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    // Stop admission so the worker drains and exits on its own.
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
    let worker = match self.handle.lock() {
      Ok(mut guard) => guard.take(),
      Err(poisoned) => poisoned.into_inner().take(),
    };
    match worker {
      Some((handle, done)) => {
        // The thread cannot be joined from here (the runtime is going away),
        // so drop the join handle and keep the completion channel: a later
        // close or reopen waits on it instead of spawning a second owner.
        drop(handle);
        self.restore_detached_close(done);
        *state = LifecycleState::Detached;
      }
      None => *state = LifecycleState::Closed,
    }
    self.lifecycle_changed.notify_all();
  }
}
