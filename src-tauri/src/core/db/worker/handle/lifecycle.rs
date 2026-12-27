use super::super::thread::spawn_thread;
use super::super::{CloseResult, Job, LifecycleState, OpenMode, WorkerCore, WorkerThread};
use crate::core::db::checkpoint::{full_save_to_main_file, FullSaveResult};
use crate::core::error::{CoreError, Result};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, MutexGuard};
use tokio::sync::oneshot;

/// Settles the lifecycle of a join that a close/reopen decision already
/// claimed (state `Closing`). Constructed **before** `spawn_blocking` and
/// moved into the blocking closure so it owns the [`WorkerThread`] even if
/// the blocking task is cancelled before starting (`F2`). If the outer async
/// future is dropped at `.await`, the blocking task keeps running and settles
/// the state on the way out - exactly once.
pub(super) struct JoinSettlement {
  core: Arc<WorkerCore>,
  worker: Option<WorkerThread>,
  settled: bool,
}

impl JoinSettlement {
  pub(super) fn new(core: Arc<WorkerCore>, worker: WorkerThread) -> Self {
    Self {
      core,
      worker: Some(worker),
      settled: false,
    }
  }

  /// Hands ownership of the [`WorkerThread`] to `join_bounded` once the
  /// blocking task actually begins running.
  pub(super) fn take_worker(&mut self) -> Option<WorkerThread> {
    self.worker.take()
  }

  /// Records the join outcome: the worker finished (`Closed`, caching `close`
  /// in `WorkerCore::last_close`) or is still running detached (`Detached`,
  /// full `WorkerThread` retained for later `handle.join()`).
  pub(super) fn settle_after_join(&mut self, detached: Option<WorkerThread>, close: CloseResult) {
    self.core.settle_after_join(detached, close);
    self.settled = true;
  }
}

impl Drop for JoinSettlement {
  fn drop(&mut self) {
    if !self.settled {
      if let Some(worker) = self.worker.take() {
        // The blocking task was cancelled before starting (or panicked before
        // taking the worker): preserve the full `WorkerThread` in
        // `detached_close` and transition back to `Detached` (`F2`).
        self.core.settle_restored_detached(worker);
      } else {
        // The join itself panicked after consuming the worker: the old
        // thread's exit is unconfirmed, so never leave `Closing` behind.
        self.core.settle_join_error();
      }
    }
  }
}

/// Settles the lifecycle of a spawn whose startup wait runs in a blocking
/// task (state `Reopening`). Same contract as [`JoinSettlement`]: it is
/// constructed before the wait, so a panic - or a dropped outer future -
/// still settles `Reopening`.
pub(super) struct StartupSettlement {
  core: Arc<WorkerCore>,
  settled: bool,
}

impl StartupSettlement {
  pub(super) fn new(core: Arc<WorkerCore>) -> Self {
    Self {
      core,
      settled: false,
    }
  }

  pub(super) fn settle_running(&mut self) {
    self.core.settle_opened(LifecycleState::Running);
    self.settled = true;
  }

  /// Settles a privately reopened worker in [`LifecycleState::FencedOpen`]
  /// instead of `Running`: the database is open and ready, but no
  /// application job is admitted until `enable_serving()` (G4).
  pub(super) fn settle_fenced(&mut self) {
    self.core.settle_opened(LifecycleState::FencedOpen);
    self.settled = true;
  }

  pub(super) fn settle_failed_start(&mut self) {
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
  pub(super) fn lock_lifecycle(&self) -> Result<MutexGuard<'_, LifecycleState>> {
    self.lifecycle.lock().map_err(|_| CoreError::WorkerShutdown)
  }

  /// Records a confirmed close result (called under `lifecycle` or in the
  /// consumed `shutdown_blocking` path).
  pub(in crate::core::db::worker) fn record_last_close(&self, close: CloseResult) {
    let mut guard = self
      .last_close
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(close);
  }

  /// Clears any cached close result when a fresh worker thread opens.
  pub(in crate::core::db::worker) fn clear_last_close(&self) {
    let mut guard = self
      .last_close
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = None;
  }

  /// Returns the cached close result, if any.
  pub(super) fn last_close(&self) -> Option<CloseResult> {
    self
      .last_close
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone()
  }

  /// Returns the cached close result for an already-`Closed` worker, or a
  /// truthful confirmed-closed / unrecorded-checkpoint result (`closed: true,
  /// full_save.ok: false`) when no prior close was recorded (`GC-H5`).
  pub(super) fn read_last_close_or_unrecorded(&self) -> CloseResult {
    self.last_close().unwrap_or_else(|| CloseResult {
      full_save: FullSaveResult::failure("no recorded close"),
      closed: true,
    })
  }

  /// Records a successful open (`Running` or `FencedOpen`), clearing any prior
  /// `last_close` in the same `lifecycle` critical section (`GC-H5`).
  pub(super) fn settle_opened(&self, next: LifecycleState) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    self.clear_last_close();
    *state = next;
    self.lifecycle_changed.notify_waiters();
  }

  /// Records the settled state of a spawn attempt and wakes anyone waiting.
  pub(super) fn settle_lifecycle(&self, next: LifecycleState) {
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
  pub(super) fn settle_join_error(&self) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    *state = LifecycleState::DetachedUnconfirmed;
    self.lifecycle_changed.notify_waiters();
  }

  /// Spawns a worker thread from the stored spec and installs its slots. The
  /// caller must own the lifecycle in `Reopening`.
  pub(super) fn spawn_from_spec(
    &self,
    open_mode: OpenMode,
  ) -> Result<std::sync::mpsc::Receiver<Result<()>>> {
    let spec = self
      .spec
      .lock()
      .map_err(|_| CoreError::WorkerShutdown)?
      .clone()
      .ok_or(CoreError::WorkerShutdown)?;
    let (sender, handle, startup_rx, done_rx) = spawn_thread(
      spec,
      open_mode,
      Arc::clone(&self.lifecycle_changed),
      Arc::clone(&self.thread_exited),
    );
    *self.sender.lock().map_err(|_| CoreError::WorkerShutdown)? = Some(sender);
    *self.handle.lock().map_err(|_| CoreError::WorkerShutdown)? = Some((handle, done_rx));
    Ok(startup_rx)
  }

  /// Starts a fresh worker thread from the stored spec and waits for its
  /// startup to report (open Ã¢â€ â€™ pragmas Ã¢â€ â€™ migrations Ã¢â€ â€™ integrity check).
  ///
  /// Takes the shared handle so the same [`StartupSettlement`] guard as
  /// [`WorkerCore::spawn_and_wait_async`] can settle `Reopening` even if the
  /// blocking wait or the settlement below panics.
  pub(super) fn spawn_and_wait_blocking(self: &Arc<Self>, open_mode: OpenMode) -> Result<()> {
    {
      let mut state = self.lock_lifecycle()?;
      if !matches!(*state, LifecycleState::Closed) {
        return Err(CoreError::WorkerShutdown);
      }
      *state = LifecycleState::Reopening;
    }
    let startup_rx = match self.spawn_from_spec(open_mode) {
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
  pub(super) fn abandon_failed_start(&self) {
    // Stop admission first, then join: the documented lock order is
    // `sender` before `handle` (the two locks are taken sequentially, never
    // nested, so this is order hygiene rather than a deadlock fix).
    if let Ok(mut guard) = self.sender.lock() {
      let _ = guard.take();
    }
    self.join_handle_blocking();
  }

  pub(super) fn join_handle_blocking(&self) {
    let worker = self.handle.lock().ok().and_then(|mut g| g.take());
    if let Some((handle, _done)) = worker {
      let _ = handle.join();
    }
  }

  pub(super) async fn submit<F, T>(&self, f: F) -> Result<T>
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

  pub(super) async fn full_save(&self, timeout_ms: u64) -> Result<FullSaveResult> {
    self
      .submit(move |conn| Ok(full_save_to_main_file(conn, timeout_ms)))
      .await
  }

  pub(super) fn begin_shutdown(&self) {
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

  pub(super) fn database_path(&self) -> Option<PathBuf> {
    self
      .spec
      .lock()
      .ok()
      .and_then(|guard| guard.as_ref().map(|spec| spec.db_path.clone()))
  }

  pub(super) fn is_shutdown(&self) -> bool {
    let Ok(state) = self.lifecycle.lock() else {
      return true;
    };
    if !matches!(*state, LifecycleState::Running) {
      return true;
    }
    self.sender.lock().map(|g| g.is_none()).unwrap_or(true)
  }

  /// Records the outcome of a bounded join: a detached thread retains its full
  /// [`WorkerThread`] (`JoinHandle` + completion channel) for a later
  /// close/reopen, a finished one records `last_close` and becomes `Closed`.
  pub(super) fn settle_after_join(&self, detached: Option<WorkerThread>, close: CloseResult) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    match detached {
      Some(worker) => {
        self.restore_detached_close(worker);
        *state = LifecycleState::Detached;
      }
      None => {
        self.record_last_close(close);
        *state = LifecycleState::Closed;
      }
    }
    self.lifecycle_changed.notify_waiters();
  }

  /// Restores a [`WorkerThread`] into `detached_close` and transitions
  /// `Closing -> Detached` when a blocking join task is cancelled before
  /// running (`F2`).
  pub(super) fn settle_restored_detached(&self, worker: WorkerThread) {
    let mut state = match self.lifecycle.lock() {
      Ok(state) => state,
      Err(poisoned) => poisoned.into_inner(),
    };
    self.restore_detached_close(worker);
    *state = LifecycleState::Detached;
    self.lifecycle_changed.notify_waiters();
  }

  /// Takes the retained detached [`WorkerThread`], if a close timed out earlier.
  pub(super) fn take_detached_close(&self) -> Option<WorkerThread> {
    self
      .detached_close
      .lock()
      .ok()
      .and_then(|mut guard| guard.take())
  }

  /// Puts a still-running detached [`WorkerThread`] back after a timeout or
  /// pre-start cancellation.
  pub(super) fn restore_detached_close(&self, worker: WorkerThread) {
    if let Ok(mut guard) = self.detached_close.lock() {
      *guard = Some(worker);
    }
  }

  /// Settles the lifecycle after the startup wait was cancelled or panicked.
  /// The worker thread was already spawned, so it may still own the
  /// connection: admission is stopped, its full [`WorkerThread`] (`JoinHandle`
  /// and completion channel) is kept for a later close/reopen and the state
  /// becomes `Detached`. With no thread left in the slot the state is
  /// `Closed`. Either way the state is written under the lifecycle lock and
  /// waiters are notified, so `Reopening` is never left behind.
  pub(in crate::core::db::worker) fn settle_cancelled_spawn(&self) {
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
      Some(worker) => {
        self.restore_detached_close(worker);
        *state = LifecycleState::Detached;
      }
      None => *state = LifecycleState::Closed,
    }
    self.lifecycle_changed.notify_waiters();
  }
}
