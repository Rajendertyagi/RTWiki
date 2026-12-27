mod close;
mod lifecycle;
mod reopen;
#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;

use super::{
  CloseResult, DbWorker, DetachedWait, LifecycleState, WorkerCore, WorkerSpec, WorkerThread,
};
use crate::core::db::checkpoint::FullSaveResult;
use crate::core::error::{CoreError, Result};
use crate::core::logging::SharedLogger;
use rusqlite::Connection;
use std::path::PathBuf;
use std::time::Duration;

/// The step a lifecycle owner takes after deciding a transition under the
/// lifecycle lock. Deciding and acting are separate so no lock is held across
/// an `.await`: the state written by the decision (e.g. `Closing`) keeps every
/// other caller out until the owner records the settled state.
pub(super) enum Transition {
  /// Nothing left to settle; the handle is closed.
  Closed,
  /// Join this worker thread (active or previously detached), bounded by the
  /// caller's deadline.
  Join(WorkerThread),
  /// Spawn a replacement worker (reopen only).
  Spawn,
  /// Another transition is in progress; wait for the lifecycle to change.
  Wait,
}

impl DbWorker {
  /// Spawn the worker thread and run startup on it (open Ã¢â€ â€™ pragmas Ã¢â€ â€™
  /// migrations Ã¢â€ â€™ integrity check), blocking until startup reports.
  /// Prefer [`DbWorker::start`](Self::start) from async code.
  pub fn start_blocking(db_path: PathBuf, logger: SharedLogger) -> Result<Self> {
    Self::start_blocking_with_mode(db_path, logger, super::OpenMode::CreateOrOpen)
  }

  fn start_blocking_with_mode(
    db_path: PathBuf,
    logger: SharedLogger,
    open_mode: super::OpenMode,
  ) -> Result<Self> {
    let worker = Self {
      core: WorkerCore::new(WorkerSpec { db_path, logger }),
    };
    worker.core.spawn_and_wait_blocking(open_mode)?;
    Ok(worker)
  }

  /// Async startup: runs the blocking startup wait off the async runtime.
  ///
  /// If the caller's future is dropped at the `.await`, the blocking task
  /// still finishes the startup and the unused worker is dropped with it:
  /// `Drop` closes admission, so the worker thread drains and exits and no
  /// thread or file lock outlives the aborted call.
  pub async fn start(db_path: PathBuf, logger: SharedLogger) -> Result<Self> {
    tokio::task::spawn_blocking(move || Self::start_blocking(db_path, logger))
      .await
      .map_err(|_| CoreError::WorkerShutdown)?
  }

  /// Internal startup entry point used by `start_backend()` immediately after
  /// its `StartupInspectionSession` has already verified
  /// `AdmissionPolicy::CreateOrOpen` and released its handles, avoiding a
  /// duplicate hot-journal full-DB copy inside the worker.
  pub(crate) async fn start_after_startup_admission(
    db_path: PathBuf,
    logger: SharedLogger,
  ) -> Result<Self> {
    tokio::task::spawn_blocking(move || {
      Self::start_blocking_with_mode(db_path, logger, super::OpenMode::CreateOrOpenPreAdmitted)
    })
    .await
    .map_err(|_| CoreError::WorkerShutdown)?
  }

  /// Runs `f` with `&mut Connection` on the worker thread and awaits its
  /// result. After shutdown (or if the worker died) this returns
  /// [`CoreError::WorkerShutdown`] Ã¢â‚¬â€ it never panics. A submit that races a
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

  /// Returns the cached [`CloseResult`] from the last confirmed close, if any
  /// (`GC-H5`). Cleared after a successful reopen.
  pub fn last_close(&self) -> Option<CloseResult> {
    self.core.last_close()
  }

  /// Waits up to `timeout` for a detached worker thread to finish exiting
  /// (`GC-H1`, `H-03`, `F2`), using the strict register-before-read `Notify`
  /// contract.
  ///
  /// Distinguishes confirmed non-detached states (`Settled`), a detached
  /// thread whose drop guard fired and is ready for `handle.join()` via
  /// [`DbWorker::close`] (`ReadyToJoin`), a still-running detached thread
  /// (`TimedOut`), and an unconfirmed lost join (`Unconfirmed`).
  pub async fn wait_for_detached_exit(&self, timeout: Duration) -> DetachedWait {
    let deadline = tokio::time::Instant::now() + timeout;
    let classify = || {
      let state = self
        .core
        .lifecycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      match *state {
        LifecycleState::Closed | LifecycleState::Running | LifecycleState::FencedOpen => {
          Some(DetachedWait::Settled)
        }
        LifecycleState::DetachedUnconfirmed => Some(DetachedWait::Unconfirmed),
        LifecycleState::Detached
          if self
            .core
            .thread_exited
            .load(std::sync::atomic::Ordering::Acquire) =>
        {
          Some(DetachedWait::ReadyToJoin)
        }
        LifecycleState::Detached | LifecycleState::Closing | LifecycleState::Reopening => None,
      }
    };

    loop {
      // Register Notify BEFORE checking lifecycle state or `thread_exited` (`H-03`).
      let notified = self.core.lifecycle_changed.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();

      if let Some(outcome) = classify() {
        return outcome;
      }

      if tokio::time::timeout_at(deadline, notified).await.is_err() {
        return classify().unwrap_or(DetachedWait::TimedOut);
      }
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
  ///
  /// Cancellation-safe: dropping the future leaves the lifecycle settlement
  /// to the blocking join/startup task, which keeps running.
  pub async fn reopen(&self, close_deadline: Duration) -> Result<()> {
    self.core.reopen(close_deadline).await
  }

  /// Restores settlement (G4, Ã‚Â§8 step 17): reopens a closed handle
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
