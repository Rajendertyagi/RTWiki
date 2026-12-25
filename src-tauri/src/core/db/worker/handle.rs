use super::thread::{join_bounded, spawn_thread, wait_for_detached};
use super::{
  CloseResult, DbWorker, Job, LifecycleState, OpenMode, WorkerCore, WorkerSpec, WorkerThread,
};
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, MutexGuard};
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
      core: WorkerCore::new(WorkerSpec {
        db_path,
        attachments_dir,
        logger,
      }),
    };
    worker.core.spawn_and_wait_blocking()?;
    Ok(worker)
  }

  /// Async startup: runs the blocking startup wait off the async runtime.
  ///
  /// If the caller's future is dropped at the `.await`, the blocking task
  /// still finishes the startup and the unused worker is dropped with it:
  /// `Drop` closes admission, so the worker thread drains and exits and no
  /// thread or file lock outlives the aborted call.
  pub async fn start(
    db_path: PathBuf,
    attachments_dir: PathBuf,
    logger: SharedLogger,
  ) -> Result<Self> {
    tokio::task::spawn_blocking(move || Self::start_blocking(db_path, attachments_dir, logger))
      .await
      .map_err(|_| CoreError::WorkerShutdown)?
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
    self.core.submit(f).await
  }

  /// Runs the bounded full save (`wal_checkpoint(TRUNCATE)`) on the
  /// worker thread. A busy checkpoint is reported in the result, not
  /// thrown.
  pub async fn full_save(&self, timeout_ms: u64) -> Result<FullSaveResult> {
    self.core.full_save(timeout_ms).await
  }

  /// Begins shutdown without consuming the handle: stops accepting new
  /// jobs (later submits fail with [`CoreError::WorkerShutdown`]) while
  /// the worker drains what is already queued. [`DbWorker::shutdown`]
  /// also does this; this entry point exists for shared `Arc<DbWorker>`
  /// handles that must observe the rejection.
  pub fn begin_shutdown(&self) {
    self.core.begin_shutdown();
  }

  /// The database file this worker owns. The spec is kept after a close so a
  /// reopen reuses it, so this is also the path a closed handle will reopen.
  /// Callers that need their own short-lived connection (a backup's
  /// `VACUUM INTO`) take it from here instead of re-deriving it from a
  /// directory.
  pub fn database_path(&self) -> Option<PathBuf> {
    self.core.database_path()
  }

  /// True once shutdown has begun (no further jobs are accepted).
  pub fn is_shutdown(&self) -> bool {
    self.core.is_shutdown()
  }

  /// True while the worker is privately reopened in `FencedOpen` (database
  /// ready, zero application `submit()` admitted). Reconciliation uses this to
  /// close a fenced worker without ever promoting it to `Running` (`G4`).
  pub fn is_fenced_open(&self) -> bool {
    let state = self
      .core
      .lifecycle
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    matches!(*state, LifecycleState::FencedOpen)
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
  ///
  /// Cancellation-safe: dropping the future leaves the lifecycle settlement
  /// to the blocking join task, which keeps running.
  pub async fn close(&self, deadline: Duration) -> CloseResult {
    self.core.close(deadline).await
  }

  /// Bounded close that moves `guard` directly into `DbWorker`'s single
  /// blocking join closure (no nested `spawn_blocking` + `Handle::block_on`,
  /// `M1`). If the outer async future is cancelled mid-join, `guard` stays
  /// alive until the blocking join exits; otherwise it is returned as `Some`.
  pub(crate) async fn close_holding<G: Send + 'static>(
    &self,
    deadline: Duration,
    guard: G,
  ) -> (CloseResult, Option<G>) {
    self.core.close_holding(deadline, guard).await
  }

  /// Waits up to `timeout` until `predicate(state)` holds on `WorkerCore`'s
  /// lifecycle state, using the register-before-read `Notify` contract
  /// (`NEW-7`): locks `lifecycle`, checks `predicate`, calls
  /// `notified.as_mut().enable()` **while still holding the lock**, drops the
  /// lock, and awaits `timeout_at(deadline, notified)` in a loop so a
  /// transition between the check and the await can never be lost.
  pub async fn wait_for_lifecycle_change<F>(&self, timeout: Duration, mut predicate: F) -> bool
  where
    F: FnMut(LifecycleState) -> bool,
  {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      let notified = {
        let state = self
          .core
          .lifecycle
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        if predicate(*state) {
          return true;
        }
        let mut notified = Box::pin(self.core.lifecycle_changed.notified());
        notified.as_mut().enable();
        notified
      };
      if tokio::time::timeout_at(deadline, notified).await.is_err() {
        let state = self
          .core
          .lifecycle
          .lock()
          .unwrap_or_else(std::sync::PoisonError::into_inner);
        return predicate(*state);
      }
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
    self.core.shutdown_blocking(deadline)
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
  ///
  /// Cancellation-safe: dropping the future leaves the lifecycle settlement
  /// to the blocking join/startup task, which keeps running.
  pub async fn reopen(&self, close_deadline: Duration) -> Result<()> {
    self.core.reopen(close_deadline).await
  }

  /// Restores settlement (G4, §8 step 17): reopens a closed handle
  /// **privately** - spawns a worker thread on the same path with
  /// [`OpenMode::OpenExisting`], confirms readiness, and settles the
  /// lifecycle in [`LifecycleState::FencedOpen`] instead of `Running`. The
  /// database is open and verified, but every application `submit()`
  /// refuses with [`CoreError::WorkerShutdown`] and [`DbWorker::reopen`]
  /// refuses, until [`DbWorker::enable_serving`] promotes it to `Running`
  /// after the terminal ledger write is durable.
  ///
  /// Any transition out of `FencedOpen` that is not `enable_serving()` -
  /// including an interruption after durable `Failed` but before promotion -
  /// closes cleanly (`FencedOpen -> Closing -> Closed`) through the ordinary
  /// [`DbWorker::close`] without ever becoming a serving worker.
  ///
  /// Cancellation-safe: dropping the future leaves the lifecycle settlement
  /// to the blocking startup task, exactly as [`DbWorker::reopen`] does.
  pub async fn reopen_fenced(&self, close_deadline: Duration) -> Result<()> {
    self.core.reopen_fenced(close_deadline).await
  }

  /// Fenced reopen that moves `guard` directly into `DbWorker`'s single
  /// blocking join/startup closures (`M1`), avoiding nested blocking tasks.
  pub(crate) async fn reopen_fenced_holding<G: Send + 'static>(
    &self,
    close_deadline: Duration,
    guard: G,
  ) -> (Result<()>, Option<G>) {
    self.core.reopen_fenced_holding(close_deadline, guard).await
  }

  /// Promotes a privately reopened ([`DbWorker::reopen_fenced`]) worker from
  /// [`LifecycleState::FencedOpen`] to [`LifecycleState::Running`],
  /// notifying lifecycle waiters. Only a `FencedOpen` worker can be
  /// promoted; anything else is a contract violation and is refused with
  /// [`CoreError::WorkerShutdown`]. The caller must already have persisted
  /// the terminal ledger record durably before calling this (G4).
  pub fn enable_serving(&self) -> Result<()> {
    self.core.enable_serving()
  }
}

/// Settles the lifecycle of a join that a close/reopen decision already
/// claimed (state `Closing`). It lives inside the blocking task, not the
/// outer async future: if that future is dropped or its task aborted at the
/// `.await`, the blocking task keeps running and this guard settles the
/// state on the way out - exactly once, and even if the task panics.
struct JoinSettlement {
  core: Arc<WorkerCore>,
  settled: bool,
}

impl JoinSettlement {
  fn new(core: Arc<WorkerCore>) -> Self {
    Self {
      core,
      settled: false,
    }
  }

  /// Records the join outcome: the worker finished (`Closed`) or is still
  /// running detached (`Detached`, completion channel kept for later).
  fn settle_after_join(&mut self, detached: Option<std::sync::mpsc::Receiver<FullSaveResult>>) {
    self.core.settle_after_join(detached);
    self.settled = true;
  }
}

impl Drop for JoinSettlement {
  fn drop(&mut self) {
    if !self.settled {
      // The join outcome was lost to a panic: the old thread's exit is
      // unconfirmed and its completion channel is gone, so never leave
      // `Closing` looking settled.
      self.core.settle_join_error();
    }
  }
}

/// Settles the lifecycle of a spawn whose startup wait runs in a blocking
/// task (state `Reopening`). Same contract as [`JoinSettlement`]: it is
/// constructed before the wait, so a panic - or a dropped outer future -
/// still settles `Reopening`.
struct StartupSettlement {
  core: Arc<WorkerCore>,
  settled: bool,
}

impl StartupSettlement {
  fn new(core: Arc<WorkerCore>) -> Self {
    Self {
      core,
      settled: false,
    }
  }

  fn settle_running(&mut self) {
    self.core.settle_lifecycle(LifecycleState::Running);
    self.settled = true;
  }

  /// Settles a privately reopened worker in [`LifecycleState::FencedOpen`]
  /// instead of `Running`: the database is open and ready, but no
  /// application job is admitted until `enable_serving()` (G4).
  fn settle_fenced(&mut self) {
    self.core.settle_lifecycle(LifecycleState::FencedOpen);
    self.settled = true;
  }

  fn settle_failed_start(&mut self) {
    self.core.abandon_failed_start();
    self.core.settle_lifecycle(LifecycleState::Closed);
    self.settled = true;
  }
}

impl Drop for StartupSettlement {
  fn drop(&mut self) {
    if !self.settled {
      // The startup outcome was lost to a panic: the spawned thread may
      // still own the connection, so stop admission and keep its completion
      // channel as detached (or record `Closed` when no thread is left).
      // Never leave `Reopening` behind.
      self.core.settle_cancelled_spawn();
    }
  }
}

impl WorkerCore {
  fn lock_lifecycle(&self) -> Result<MutexGuard<'_, LifecycleState>> {
    self.lifecycle.lock().map_err(|_| CoreError::WorkerShutdown)
  }

  /// Records the settled state of a spawn attempt and wakes anyone waiting.
  fn settle_lifecycle(&self, next: LifecycleState) {
    match self.lifecycle.lock() {
      Ok(mut state) => *state = next,
      Err(poisoned) => *poisoned.into_inner() = next,
    }
    self.lifecycle_changed.notify_waiters();
  }

  /// Settles the lifecycle after a cancelled or panicked join. The old worker
  /// thread's exit is unconfirmed and its completion channel was lost with the
  /// blocking task, so the state becomes [`LifecycleState::DetachedUnconfirmed`]
  /// and every later reopen is refused rather than risking a second owner of
  /// the same SQLite file.
  fn settle_join_error(&self) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    *state = LifecycleState::DetachedUnconfirmed;
    self.lifecycle_changed.notify_waiters();
  }

  /// Spawns a worker thread from the stored spec and installs its slots. The
  /// caller must own the lifecycle in `Reopening`.
  fn spawn_from_spec(&self, open_mode: OpenMode) -> Result<std::sync::mpsc::Receiver<Result<()>>> {
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx, done_rx) = spawn_thread(spec, open_mode);
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some((handle, done_rx));
    Ok(startup_rx)
  }

  /// Starts a fresh worker thread from the stored spec and waits for its
  /// startup to report (open → pragmas → migrations → integrity check).
  ///
  /// Takes the shared handle so the same [`StartupSettlement`] guard as
  /// [`WorkerCore::spawn_and_wait_async`] can settle `Reopening` even if the
  /// blocking wait or the settlement below panics.
  fn spawn_and_wait_blocking(self: &Arc<Self>) -> Result<()> {
    {
      let mut state = self.lock_lifecycle()?;
      if !matches!(*state, LifecycleState::Closed) {
        return Err(CoreError::WorkerShutdown);
      }
      *state = LifecycleState::Reopening;
    }
    let startup_rx = match self.spawn_from_spec(OpenMode::CreateOrOpen) {
      Ok(rx) => rx,
      Err(err) => {
        self.settle_lifecycle(LifecycleState::Closed);
        return Err(err);
      }
    };
    let mut settlement = StartupSettlement::new(Arc::clone(self));
    match startup_rx.recv() {
      Ok(Ok(())) => {
        settlement.settle_running();
        Ok(())
      }
      Ok(Err(err)) => {
        settlement.settle_failed_start();
        Err(err)
      }
      Err(_) => {
        settlement.settle_failed_start();
        Err(CoreError::WorkerShutdown)
      }
    }
  }

  /// Joins a thread whose startup failed and clears the sender so the
  /// handle reports itself shut down rather than half-open.
  fn abandon_failed_start(&self) {
    // Stop admission first, then join: the documented lock order is
    // `sender` before `handle` (the two locks are taken sequentially, never
    // nested, so this is order hygiene rather than a deadlock fix).
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
    self.join_handle_blocking();
  }

  fn join_handle_blocking(&self) {
    let worker = self.handle.lock().ok().and_then(|mut g| g.take());
    if let Some((handle, _done)) = worker {
      let _ = handle.join();
    }
  }

  async fn submit<F, T>(&self, f: F) -> Result<T>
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

  async fn full_save(&self, timeout_ms: u64) -> Result<FullSaveResult> {
    self
      .submit(move |conn| Ok(full_save_to_main_file(conn, timeout_ms)))
      .await
  }

  fn begin_shutdown(&self) {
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

  fn database_path(&self) -> Option<PathBuf> {
    self
      .spec
      .lock()
      .ok()
      .and_then(|guard| guard.as_ref().map(|spec| spec.db_path.clone()))
  }

  fn is_shutdown(&self) -> bool {
    let Ok(state) = self.lifecycle.lock() else {
      return true;
    };
    if !matches!(*state, LifecycleState::Running) {
      return true;
    }
    self.sender.lock().map(|g| g.is_none()).unwrap_or(true)
  }

  async fn close(self: &Arc<Self>, deadline: Duration) -> CloseResult {
    self.close_holding(deadline, ()).await.0
  }

  async fn close_holding<G: Send + 'static>(
    self: &Arc<Self>,
    deadline: Duration,
    guard: G,
  ) -> (CloseResult, Option<G>) {
    let started = Instant::now();
    let mut guard = Some(guard);
    loop {
      let transition = match self.decide_close(started, deadline).await {
        Ok(transition) => transition,
        Err(close) => return (close, guard),
      };
      match transition {
        Transition::Closed => {
          return (
            CloseResult {
              full_save: FullSaveResult::success(),
              closed: true,
            },
            guard,
          );
        }
        Transition::Join((handle, done)) => {
          // Whatever was left of the deadline after waiting for another
          // transition is what this join may use: the whole call stays bounded.
          let remaining = deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let core = Arc::clone(self);
          let held = guard.take();
          return match tokio::task::spawn_blocking(move || {
            // The settlement and caller guard live here, not in the outer
            // future: if that future is dropped at the await below, this task
            // still runs and settles `Closing` before releasing `held` (`M1`).
            let mut settlement = JoinSettlement::new(core);
            let (close, detached) = join_bounded(handle, done, remaining);
            settlement.settle_after_join(detached);
            (close, held)
          })
          .await
          {
            Ok((close, held)) => (close, held),
            Err(_) => {
              // A task cancelled before it ran never joined, so its thread
              // handle and completion channel are gone; a panic was already
              // settled as unconfirmed by the guard. Both are unconfirmed
              // exits, and settling again is idempotent.
              self.settle_join_error();
              (
                CloseResult {
                  full_save: FullSaveResult::failure("database worker shutdown task failed"),
                  closed: false,
                },
                None,
              )
            }
          };
        }
        Transition::SettleDetached(done) => {
          let remaining = deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let core = Arc::clone(self);
          let held = guard.take();
          return match tokio::task::spawn_blocking(move || {
            let mut settlement = JoinSettlement::new(core);
            let (close, still_running) = wait_for_detached(done, remaining);
            settlement.settle_after_join(still_running);
            (close, held)
          })
          .await
          {
            Ok((close, held)) => (close, held),
            Err(_) => {
              self.settle_join_error();
              (
                CloseResult {
                  full_save: FullSaveResult::failure("database worker shutdown task failed"),
                  closed: false,
                },
                None,
              )
            }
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
  async fn decide_close(
    &self,
    started: Instant,
    deadline: Duration,
  ) -> std::result::Result<Transition, CloseResult> {
    // The lifecycle guard is confined to this block: it is never held across
    // the await below (a std MutexGuard is not Send, so it would break every
    // Axum handler future that reaches this path).
    let wait = {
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
        LifecycleState::Closed => return Ok(Transition::Closed),
        LifecycleState::Detached => match self.take_detached_close() {
          Some(done) => {
            // Claim the settlement like any other transition: a second
            // caller must wait on Notify, not conclude the channel is lost.
            *state = LifecycleState::Closing;
            return Ok(Transition::SettleDetached(done));
          }
          None => {
            // Detached always keeps the completion channel; a missing one
            // means the exit is unconfirmed, so the slot cannot claim closed.
            *state = LifecycleState::DetachedUnconfirmed;
            self.lifecycle_changed.notify_waiters();
            return Err(CloseResult {
              full_save: FullSaveResult::failure(
                "the previous database worker close lost its completion channel",
              ),
              closed: false,
            });
          }
        },
        LifecycleState::DetachedUnconfirmed => {
          return Err(CloseResult {
            full_save: FullSaveResult::failure(
              "the previous database worker exit is unconfirmed; refusing to close",
            ),
            closed: false,
          })
        }
        LifecycleState::Running => {
          *state = LifecycleState::Closing;
          let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
          drop(sender);
          match self.handle.lock().ok().and_then(|mut guard| guard.take()) {
            Some(worker) => return Ok(Transition::Join(worker)),
            None => {
              *state = LifecycleState::Closed;
              self.lifecycle_changed.notify_waiters();
              return Ok(Transition::Closed);
            }
          }
        }
        // A privately reopened worker (G4) closes exactly like a running
        // one: `FencedOpen -> Closing -> Closed`. Its sender admits no
        // application jobs, so dropping it drains nothing and the bounded
        // join below settles `Closed` (or `Detached` on timeout) - never
        // through `Running`.
        LifecycleState::FencedOpen => {
          *state = LifecycleState::Closing;
          let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
          drop(sender);
          match self.handle.lock().ok().and_then(|mut guard| guard.take()) {
            Some(worker) => return Ok(Transition::Join(worker)),
            None => {
              *state = LifecycleState::Closed;
              self.lifecycle_changed.notify_waiters();
              return Ok(Transition::Closed);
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
          // Registered while the lifecycle lock is held, so a settle that
          // notifies in between cannot be missed; awaited after this block.
          Some({
            let mut notified = Box::pin(self.lifecycle_changed.notified());
            // Register the waiter before the guard is released: enable() is what
            // makes a notify_waiters() from a settling caller observable.
            notified.as_mut().enable();
            (notified, remaining)
          })
        }
      }
    };
    if let Some((notified, remaining)) = wait {
      let _ = tokio::time::timeout(remaining, notified).await;
    }
    Ok(Transition::Wait)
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
    self.lifecycle_changed.notify_waiters();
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

  fn shutdown_blocking(&self, deadline: Duration) -> FullSaveResult {
    // A lost join channel means the old thread's exit is unconfirmed: report
    // it as a failure, exactly as `close()`/`reopen()` do, instead of
    // claiming success because no handle or channel is left.
    if let Ok(state) = self.lifecycle.lock() {
      if matches!(*state, LifecycleState::DetachedUnconfirmed) {
        return FullSaveResult::failure("the previous database worker exit is unconfirmed");
      }
    }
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

  async fn reopen(self: &Arc<Self>, close_deadline: Duration) -> Result<()> {
    let started = Instant::now();
    loop {
      match self.decide_reopen(started, close_deadline).await? {
        Transition::Join((handle, done)) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let core = Arc::clone(self);
          let close = match tokio::task::spawn_blocking(move || {
            // Settlement inside the blocking task: an aborted outer future
            // cannot strand `Closing` (see `close`).
            let mut settlement = JoinSettlement::new(core);
            let (close, detached) = join_bounded(handle, done, remaining);
            settlement.settle_after_join(detached);
            close
          })
          .await
          {
            Ok(close) => close,
            Err(_) => {
              // The join was cancelled or panicked: settle so `Closing` is
              // never stranded, and refuse the reopen because the old
              // thread's exit is unconfirmed. One error contract for every
              // refusal inside reopen().
              self.settle_join_error();
              return Err(CoreError::WorkerNotClosed(
                "database worker shutdown task failed; refusing to reopen".to_string(),
              ));
            }
          };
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
          let core = Arc::clone(self);
          let close = match tokio::task::spawn_blocking(move || {
            let mut settlement = JoinSettlement::new(core);
            let (close, still_running) = wait_for_detached(done, remaining);
            settlement.settle_after_join(still_running);
            close
          })
          .await
          {
            Ok(close) => close,
            Err(_) => {
              self.settle_join_error();
              return Err(CoreError::WorkerNotClosed(
                "database worker shutdown task failed; refusing to reopen".to_string(),
              ));
            }
          };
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

  /// Restore-settlement reopen (G4): like [`WorkerCore::reopen`], but the
  /// spawned worker settles in [`LifecycleState::FencedOpen`] instead of
  /// `Running`, admitting zero application jobs until
  /// [`WorkerCore::enable_serving`] is called after the terminal ledger
  /// write is durable. Only a `Closed` handle can be fenced open; every
  /// other state follows the same refuse/wait rules as [`WorkerCore::reopen`].
  async fn reopen_fenced(self: &Arc<Self>, close_deadline: Duration) -> Result<()> {
    self.reopen_fenced_holding(close_deadline, ()).await.0
  }

  async fn reopen_fenced_holding<G: Send + 'static>(
    self: &Arc<Self>,
    close_deadline: Duration,
    guard: G,
  ) -> (Result<()>, Option<G>) {
    let started = Instant::now();
    let mut guard = Some(guard);
    loop {
      let transition = match self.decide_reopen(started, close_deadline).await {
        Ok(transition) => transition,
        Err(err) => return (Err(err), guard),
      };
      match transition {
        Transition::Join((handle, done)) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let core = Arc::clone(self);
          let held = guard.take();
          let close = match tokio::task::spawn_blocking(move || {
            let mut settlement = JoinSettlement::new(core);
            let (close, detached) = join_bounded(handle, done, remaining);
            settlement.settle_after_join(detached);
            (close, held)
          })
          .await
          {
            Ok((close, held)) => {
              guard = held;
              close
            }
            Err(_) => {
              self.settle_join_error();
              return (
                Err(CoreError::WorkerNotClosed(
                  "database worker shutdown task failed; refusing to reopen fenced".to_string(),
                )),
                None,
              );
            }
          };
          if !close.closed {
            return (
              Err(CoreError::WorkerNotClosed(format!(
                "close did not finish within {}ms ({}); refusing to reopen fenced",
                close_deadline.as_millis(),
                close
                  .full_save
                  .detail
                  .unwrap_or_else(|| "no detail".to_string())
              ))),
              guard,
            );
          }
        }
        Transition::SettleDetached(done) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let core = Arc::clone(self);
          let held = guard.take();
          let close = match tokio::task::spawn_blocking(move || {
            let mut settlement = JoinSettlement::new(core);
            let (close, still_running) = wait_for_detached(done, remaining);
            settlement.settle_after_join(still_running);
            (close, held)
          })
          .await
          {
            Ok((close, held)) => {
              guard = held;
              close
            }
            Err(_) => {
              self.settle_join_error();
              return (
                Err(CoreError::WorkerNotClosed(
                  "database worker shutdown task failed; refusing to reopen fenced".to_string(),
                )),
                None,
              );
            }
          };
          if !close.closed {
            return (
              Err(CoreError::WorkerNotClosed(format!(
                "a previous close did not finish within {}ms ({}); refusing to reopen fenced",
                close_deadline.as_millis(),
                close
                  .full_save
                  .detail
                  .unwrap_or_else(|| "no detail".to_string())
              ))),
              guard,
            );
          }
        }
        Transition::Spawn => {
          return self
            .spawn_and_wait_with_holding(|settlement| settlement.settle_fenced(), guard)
            .await;
        }
        Transition::Closed => unreachable!("reopen never reports closed without spawning"),
        Transition::Wait => continue,
      }
    }
  }

  /// Promotes a privately reopened worker from [`LifecycleState::FencedOpen`]
  /// to [`LifecycleState::Running`]. Called only after the terminal ledger
  /// record is durable (G4); anything else is refused.
  fn enable_serving(&self) -> Result<()> {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    if !matches!(*state, LifecycleState::FencedOpen) {
      return Err(CoreError::WorkerShutdown);
    }
    *state = LifecycleState::Running;
    drop(state);
    self.lifecycle_changed.notify_waiters();
    Ok(())
  }

  /// Decides the next reopen step under the lifecycle lock. Only `Spawn`
  /// leaves the lifecycle in `Reopening`; every other return either waits or
  /// has already settled back to `Closed`/`Detached`.
  async fn decide_reopen(&self, started: Instant, close_deadline: Duration) -> Result<Transition> {
    // The lifecycle guard is confined to this block and never held across the
    // await below (a std MutexGuard is not Send).
    let wait = {
      let mut state = self.lock_lifecycle()?;
      match *state {
        LifecycleState::Running => {
          *state = LifecycleState::Closing;
          let sender = self.sender.lock().ok().and_then(|mut guard| guard.take());
          drop(sender);
          match self.handle.lock().ok().and_then(|mut guard| guard.take()) {
            Some(worker) => return Ok(Transition::Join(worker)),
            None => {
              // Only `Spawn` may leave the lifecycle in `Reopening`, so a
              // concurrent caller waits here instead of spawning a second owner.
              *state = LifecycleState::Reopening;
              return Ok(Transition::Spawn);
            }
          }
        }
        LifecycleState::Detached => match self.take_detached_close() {
          Some(done) => {
            // Claim the settlement like any other transition: a second
            // caller must wait on Notify, not conclude the channel is lost.
            *state = LifecycleState::Closing;
            return Ok(Transition::SettleDetached(done));
          }
          None => {
            // The completion channel is lost: the old thread's exit is
            // unconfirmed, so a second owner must never be spawned.
            *state = LifecycleState::DetachedUnconfirmed;
            self.lifecycle_changed.notify_waiters();
            return Err(CoreError::WorkerNotClosed(
              "the previous database worker close lost its completion channel; refusing to reopen"
                .to_string(),
            ));
          }
        },
        LifecycleState::DetachedUnconfirmed => {
          return Err(CoreError::WorkerNotClosed(
            "the previous database worker exit is unconfirmed; refusing to reopen".to_string(),
          ))
        }
        LifecycleState::Closed => {
          *state = LifecycleState::Reopening;
          return Ok(Transition::Spawn);
        }
        // A privately reopened worker (G4) is never reopened through the
        // public path: it is promoted with `enable_serving()` or closed
        // with `close()`, and a second owner of the same database file can
        // never be spawned behind its back.
        LifecycleState::FencedOpen => {
          return Err(CoreError::WorkerNotClosed(
            "the database worker is fenced open for restore settlement; refusing to reopen"
              .to_string(),
          ))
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
          // Registered while the lifecycle lock is held, so a settle that
          // notifies in between cannot be missed; awaited after this block.
          Some({
            let mut notified = Box::pin(self.lifecycle_changed.notified());
            // Register the waiter before the guard is released: enable() is what
            // makes a notify_waiters() from a settling caller observable.
            notified.as_mut().enable();
            (notified, remaining)
          })
        }
      }
    };
    if let Some((notified, remaining)) = wait {
      let _ = tokio::time::timeout(remaining, notified).await;
    }
    Ok(Transition::Wait)
  }

  /// Spawns and waits for startup while owning the lifecycle in `Reopening`.
  /// Reopen strictly uses [`OpenMode::OpenExisting`] so a missing database is
  /// never silently created during restore settlement.
  async fn spawn_and_wait_async(self: &Arc<Self>) -> Result<()> {
    self
      .spawn_and_wait_with(|settlement| settlement.settle_running())
      .await
  }

  /// Spawns and waits for startup while owning the lifecycle in `Reopening`,
  /// settling the outcome through `settle` (the shared startup settlement
  /// path: a dropped outer future or a panic still settles `Reopening`).
  async fn spawn_and_wait_with(
    self: &Arc<Self>,
    settle: impl FnOnce(&mut StartupSettlement) + Send + 'static,
  ) -> Result<()> {
    self.spawn_and_wait_with_holding(settle, Some(())).await.0
  }

  async fn spawn_and_wait_with_holding<G: Send + 'static>(
    self: &Arc<Self>,
    settle: impl FnOnce(&mut StartupSettlement) + Send + 'static,
    guard: Option<G>,
  ) -> (Result<()>, Option<G>) {
    let startup_rx = match self.spawn_from_spec(OpenMode::OpenExisting) {
      Ok(rx) => rx,
      Err(err) => {
        self.settle_lifecycle(LifecycleState::Closed);
        return (Err(err), guard);
      }
    };
    let core = Arc::clone(self);
    match tokio::task::spawn_blocking(move || {
      // Settlement and caller guard inside the blocking task: an aborted outer
      // future cannot strand `Reopening` or drop `guard` early (`M1`).
      let mut settlement = StartupSettlement::new(core);
      let res = match startup_rx.recv() {
        Ok(Ok(())) => {
          settle(&mut settlement);
          Ok(())
        }
        Ok(Err(err)) => {
          settlement.settle_failed_start();
          Err(err)
        }
        Err(_) => {
          settlement.settle_failed_start();
          Err(CoreError::WorkerShutdown)
        }
      };
      (res, guard)
    })
    .await
    {
      Ok((result, guard)) => (result, guard),
      Err(err) => {
        // A task cancelled before it ran never settled (the guard never ran):
        // the spawned thread still owns the connection, so detach it with its
        // completion channel kept. A panic was already settled by the guard.
        if err.is_cancelled() {
          self.settle_cancelled_spawn();
        }
        (Err(CoreError::WorkerShutdown), None)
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
    self.lifecycle_changed.notify_waiters();
  }
}

#[cfg(test)]
mod lifecycle_tests {
  use super::*;
  use crate::core::logging::{create_console_logger, LogContext, Logger};
  use std::sync::atomic::{AtomicBool, Ordering};
  use std::sync::{Arc, Mutex};

  fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-handle-test-{label}-{}",
      uuid::Uuid::new_v4()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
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

  /// Waits until the lifecycle matches `want`, yielding to the runtime
  /// between reads (no sleeps) so the transition tasks can make progress.
  /// `Closing`/`Reopening` are claimed by their owner without a notification,
  /// so a `Notify` waiter could miss them; the state itself is the gate.
  async fn wait_for_lifecycle(worker: &DbWorker, want: impl Fn(LifecycleState) -> bool) {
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
  struct HeldJob {
    entered: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::Sender<()>,
    task: tokio::task::JoinHandle<Result<()>>,
  }

  fn hold_job(worker: &Arc<DbWorker>) -> HeldJob {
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
  struct GateLogger {
    armed: AtomicBool,
    entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
  }

  impl GateLogger {
    fn new() -> (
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

    fn arm(&self) {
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

  /// Without its completion channel a detached close cannot be proven
  /// finished, so a reopen must refuse instead of spawning a second owner of
  /// the same SQLite file, and the refusal persists.
  #[tokio::test]
  async fn a_detached_close_without_its_channel_refuses_reopen() {
    let dir = temp_dir("t1");
    let worker = start_worker(&dir).await;
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Detached;
    }

    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("a detached close without its channel must refuse");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::DetachedUnconfirmed
    );

    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("the refusal persists");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");

    // Restore the real lifecycle and close the live worker.
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
    }
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A lost join (cancelled/panicked blocking task) settles as unconfirmed,
  /// never as `Closed`, and every later reopen is refused.
  #[tokio::test]
  async fn a_lost_join_settles_unconfirmed_and_never_reopens() {
    let dir = temp_dir("t2");
    let worker = start_worker(&dir).await;
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Reopening;
    }
    worker.core.settle_join_error();
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::DetachedUnconfirmed
    );

    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("an unconfirmed exit must refuse a reopen");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
    let close = worker.close(Duration::from_millis(100)).await;
    assert!(
      !close.closed,
      "an unconfirmed exit is never reported closed"
    );

    // Clean up the still-live worker: stop admission and join it.
    if let Ok(mut sender) = worker.core.sender.lock() {
      let _ = sender.take();
    }
    let worker_thread = worker
      .core
      .handle
      .lock()
      .ok()
      .and_then(|mut guard| guard.take());
    if let Some((handle, _done)) = worker_thread {
      let _ = handle.join();
    }
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
    }
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A `Reopening` decision must leave the lifecycle in `Reopening` (only
  /// `Spawn` may do that), so a concurrent caller waits instead of spawning.
  #[tokio::test]
  async fn a_running_state_without_a_handle_enters_reopening_before_spawn() {
    let dir = temp_dir("t3");
    let worker = start_worker(&dir).await;
    let taken = worker
      .core
      .handle
      .lock()
      .ok()
      .and_then(|mut guard| guard.take());
    assert!(taken.is_some());

    let transition = worker
      .core
      .decide_reopen(Instant::now(), Duration::from_secs(1))
      .await
      .expect("decides");
    assert!(matches!(transition, Transition::Spawn));
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Reopening
    );

    // Clean up: stop admission, join the still-running thread.
    if let Ok(mut sender) = worker.core.sender.lock() {
      let _ = sender.take();
    }
    if let Some((handle, _done)) = taken {
      let _ = handle.join();
    }
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
    }
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A consumed handle whose previous close lost its completion channel must
  /// report the failure, not a false success.
  #[tokio::test]
  async fn shutdown_blocking_reports_an_unconfirmed_exit() {
    let dir = temp_dir("t5");
    let worker = start_worker(&dir).await;
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::DetachedUnconfirmed;
    }
    let result = worker.shutdown_blocking(Duration::from_secs(10));
    assert!(
      !result.ok,
      "an unconfirmed exit is not a successful shutdown"
    );
    assert!(
      result
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("unconfirmed")),
      "{result:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// The wait for another transition must yield, not block the runtime: on a
  /// current-thread runtime the waker task can only run if `decide_reopen`
  /// awaits instead of blocking on a condition variable.
  #[tokio::test(flavor = "current_thread")]
  async fn waiting_for_another_transition_yields_on_a_current_thread_runtime() {
    let dir = temp_dir("t4");
    let worker = Arc::new(start_worker(&dir).await);
    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closing;
    }
    let waker = {
      let worker = worker.clone();
      tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut state = worker.core.lifecycle.lock().expect("lifecycle");
        *state = LifecycleState::Closed;
        worker.core.lifecycle_changed.notify_waiters();
      })
    };

    let started = Instant::now();
    // `decide_reopen` returns `Wait` after one wait iteration (the loop lives
    // in `reopen`), so drive it until it decides.
    let mut transition = worker
      .core
      .decide_reopen(started, Duration::from_secs(2))
      .await
      .expect("decides");
    let mut rounds = 0;
    while matches!(transition, Transition::Wait) {
      rounds += 1;
      assert!(rounds < 100, "the wait never settled");
      transition = worker
        .core
        .decide_reopen(started, Duration::from_secs(2))
        .await
        .expect("decides");
    }
    assert!(matches!(transition, Transition::Spawn));
    assert!(
      started.elapsed() < Duration::from_secs(1),
      "the wait returned when notified, not at the deadline"
    );
    waker.await.expect("the waker task ran: the wait yielded");

    {
      *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
    }
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Aborting the outer `close()` future at the join must not strand
  /// `Closing`: the blocking join task keeps running and settles it, so a
  /// later close and reopen both work.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn aborting_close_while_a_job_runs_settles_the_lifecycle() {
    let dir = temp_dir("abort-close");
    let worker = Arc::new(start_worker(&dir).await);
    let held = hold_job(&worker);
    held
      .entered
      .recv_timeout(Duration::from_secs(5))
      .expect("the held job is running on the worker thread");

    let closer = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move { worker.close(Duration::from_secs(30)).await })
    };
    // The abort is placed deterministically: the close owns the lifecycle
    // (`Closing`) and is blocked in the join of the still-running job.
    wait_for_lifecycle(&worker, |state| state == LifecycleState::Closing).await;
    closer.abort();
    assert!(closer
      .await
      .expect_err("the close was aborted")
      .is_cancelled());

    // Release the job: the detached join task completes and settles.
    held.release.send(()).expect("release the held job");
    held
      .task
      .await
      .expect("held task joins")
      .expect("held job ok");
    wait_for_lifecycle(&worker, |state| state == LifecycleState::Closed).await;

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(
      close.closed,
      "a close after the aborted one settles: {close:?}"
    );
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after an aborted close");
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the reopened worker serves");
    assert_eq!(probe, 1);
    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(final_close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Aborting the outer `reopen()` future during the shutdown/join of the old
  /// worker must not strand `Closing`: the blocking join task settles it, so a
  /// later close and reopen both work.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn aborting_reopen_during_the_join_settles_the_lifecycle() {
    let dir = temp_dir("abort-reopen-join");
    let worker = Arc::new(start_worker(&dir).await);
    let held = hold_job(&worker);
    held
      .entered
      .recv_timeout(Duration::from_secs(5))
      .expect("the held job is running on the worker thread");

    let reopener = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move { worker.reopen(Duration::from_secs(30)).await })
    };
    // The abort is placed deterministically: reopen first closes the running
    // worker (`Closing`) and is blocked in the join of the held job.
    wait_for_lifecycle(&worker, |state| state == LifecycleState::Closing).await;
    reopener.abort();
    assert!(reopener
      .await
      .expect_err("the reopen was aborted")
      .is_cancelled());

    held.release.send(()).expect("release the held job");
    held
      .task
      .await
      .expect("held task joins")
      .expect("held job ok");
    wait_for_lifecycle(&worker, |state| state == LifecycleState::Closed).await;

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(
      close.closed,
      "a close after the aborted reopen settles: {close:?}"
    );
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after an aborted reopen");
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the reopened worker serves");
    assert_eq!(probe, 1);
    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(final_close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Aborting the outer `reopen()` future while the replacement thread is
  /// still starting (`Reopening`) must not strand the state: the blocking
  /// startup wait settles it as running, and the handle serves.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn aborting_reopen_during_spawn_settles_the_lifecycle() {
    let dir = temp_dir("abort-reopen-spawn");
    let (logger, entered, release) = GateLogger::new();
    let worker = Arc::new(
      DbWorker::start(
        dir.join("rtwiki.sqlite"),
        dir.join("attachments"),
        logger.clone(),
      )
      .await
      .expect("worker starts"),
    );
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    logger.arm();
    let reopener = {
      let worker = Arc::clone(&worker);
      tokio::spawn(async move { worker.reopen(Duration::from_secs(30)).await })
    };
    // The abort is placed deterministically: the replacement thread is inside
    // startup, blocked on the logger gate, while the outer future awaits it.
    entered
      .recv_timeout(Duration::from_secs(5))
      .expect("the replacement thread reached the startup gate");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Reopening
    );
    reopener.abort();
    assert!(reopener
      .await
      .expect_err("the reopen was aborted")
      .is_cancelled());

    // Release startup: the detached blocking wait settles `Running`.
    release.send(()).expect("release the startup gate");
    wait_for_lifecycle(&worker, |state| state == LifecycleState::Running).await;

    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the worker the aborted reopen started serves");
    assert_eq!(probe, 1);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("reopen after the aborted spawn");
    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(final_close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Aborting `DbWorker::start()` must not leak the worker thread or its file
  /// lock: the detached startup finishes, drops the unused handle (which stops
  /// admission), and the thread drains and closes. On Windows an open SQLite
  /// connection blocks the rename, so a successful rename proves the lock is
  /// gone; a clean start on the same path then succeeds.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn aborting_start_leaks_no_thread_or_file_lock() {
    let dir = temp_dir("abort-start");
    let (logger, entered, release) = GateLogger::new();
    logger.arm();
    let db_path = dir.join("rtwiki.sqlite");
    let starter = {
      let logger = logger.clone();
      let db_path = db_path.clone();
      let attachments = dir.join("attachments");
      tokio::spawn(async move { DbWorker::start(db_path, attachments, logger).await })
    };
    // The abort is placed deterministically: startup is blocked on the gate.
    entered
      .recv_timeout(Duration::from_secs(5))
      .expect("startup reached the gate");
    starter.abort();
    assert!(starter
      .await
      .expect_err("the start was aborted")
      .is_cancelled());
    release.send(()).expect("release the startup gate");

    let moved = dir.join("rtwiki.released.sqlite");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
      match std::fs::rename(&db_path, &moved) {
        Ok(()) => {
          std::fs::rename(&moved, &db_path).expect("put the database back");
          break;
        }
        Err(err) => {
          assert!(
            Instant::now() < deadline,
            "the aborted start leaked the database file lock: {err}"
          );
          tokio::time::sleep(Duration::from_millis(20)).await;
        }
      }
    }

    let worker = DbWorker::start(db_path, dir.join("attachments"), logger)
      .await
      .expect("a clean start after the abort");
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the restarted worker serves");
    assert_eq!(probe, 1);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// `R10-C2` fence contract (G4): a privately reopened worker settles in
  /// `FencedOpen` and admits nothing - `submit()` refuses with
  /// `CoreError::WorkerShutdown` and `reopen()` refuses - until
  /// `enable_serving()` promotes it to `Running` after the durable terminal
  /// record. A `Running` worker can never be promoted a second time.
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn a_fenced_open_worker_admits_nothing_until_enable_serving() {
    let dir = temp_dir("fenced-open");
    let worker = Arc::new(start_worker(&dir).await);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    worker
      .reopen_fenced(Duration::from_secs(10))
      .await
      .expect("the fenced reopen succeeds");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::FencedOpen
    );
    assert!(
      worker.is_shutdown(),
      "a fenced-open worker reports shutdown to application callers"
    );

    // Application work is refused while the fence is up.
    let err = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect_err("a fenced-open worker refuses application work");
    assert!(matches!(err, CoreError::WorkerShutdown), "{err:?}");

    // The public reopen path refuses: a second owner of the same database
    // file can never be spawned behind the fence.
    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("a fenced-open worker refuses reopen");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
    let message = match &err {
      CoreError::WorkerNotClosed(message) => message.clone(),
      other => panic!("expected WorkerNotClosed, got {other:?}"),
    };
    assert!(
      message.contains("fenced open"),
      "the refusal names the fence: {message}"
    );

    // The durable record is written; only now may serving be enabled.
    worker
      .enable_serving()
      .expect("the durable record permits promotion");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Running
    );
    assert!(!worker.is_shutdown());
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the promoted worker serves");
    assert_eq!(probe, 1);

    // Promotion is a one-way door: a second `enable_serving()` is a contract
    // violation and is refused.
    let err = worker
      .enable_serving()
      .expect_err("a Running worker cannot be promoted twice");
    assert!(matches!(err, CoreError::WorkerShutdown), "{err:?}");

    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// `R10-C2` interruption contract: while the worker is `FencedOpen` (before
  /// `enable_serving()`), `close()` runs `FencedOpen -> Closing -> Closed` and
  /// never promotes to `Running`. This is the deterministic form of
  /// "interruption after the durable `Failed` record but before promotion".
  #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
  async fn closing_from_fenced_open_never_promotes_to_running() {
    let dir = temp_dir("fenced-close");
    let worker = Arc::new(start_worker(&dir).await);
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");

    worker
      .reopen_fenced(Duration::from_secs(10))
      .await
      .expect("the fenced reopen succeeds");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::FencedOpen
    );

    // No `enable_serving()`: the fence is never lifted. Close must still
    // succeed, and the lifecycle must end at `Closed`, never `Running`.
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    assert_eq!(
      *worker.core.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Closed
    );

    // A closed worker can be reopened through the public path again: the
    // fence was only ever a state of the private reopen, not a permanent
    // property of the file.
    worker
      .reopen(Duration::from_secs(10))
      .await
      .expect("a closed worker reopens normally");
    let probe = worker
      .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
      .await
      .expect("the reopened worker serves");
    assert_eq!(probe, 1);
    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(final_close.closed);
    let _ = std::fs::remove_dir_all(&dir);
  }
}
