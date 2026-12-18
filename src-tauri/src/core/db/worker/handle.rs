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
      lifecycle_changed: std::sync::Arc::new(tokio::sync::Notify::new()),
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
      let transition = match self.decide_close(started, deadline).await {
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
            Err(_) => {
              // The join was cancelled or panicked: the old thread's exit is
              // unconfirmed, so record that instead of stranding `Closing`.
              self.settle_join_error();
              CloseResult {
                full_save: FullSaveResult::failure("database worker shutdown task failed"),
                closed: false,
              }
            }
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
            Err(_) => {
              self.settle_join_error();
              CloseResult {
                full_save: FullSaveResult::failure("database worker shutdown task failed"),
                closed: false,
              }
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
            let mut notified = Box::pin(self.lifecycle_changed.clone().notified_owned());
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

  /// Bounded shutdown of a consumed handle ([`DbWorker::close`] then
  /// drop). Returns the checkpoint result (busy is a reported failure,
  /// not an error and not a hang).
  pub async fn shutdown(self, deadline: Duration) -> FullSaveResult {
    self.close(deadline).await.full_save
  }

  /// Synchronous bounded shutdown (see [`DbWorker::shutdown`]).
  pub fn shutdown_blocking(self, deadline: Duration) -> FullSaveResult {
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
      match self.decide_reopen(started, close_deadline).await? {
        Transition::Join((handle, done)) => {
          let remaining = close_deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          let (close, detached) = match tokio::task::spawn_blocking(move || {
            join_bounded(handle, done, remaining)
          })
          .await
          {
            Ok(joined) => joined,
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
            match tokio::task::spawn_blocking(move || wait_for_detached(done, remaining)).await {
              Ok(waited) => waited,
              Err(_) => {
                self.settle_join_error();
                return Err(CoreError::WorkerNotClosed(
                  "database worker shutdown task failed; refusing to reopen".to_string(),
                ));
              }
            };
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
            let mut notified = Box::pin(self.lifecycle_changed.clone().notified_owned());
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
    self.lifecycle_changed.notify_waiters();
  }
}

#[cfg(test)]
mod lifecycle_tests {
  use super::*;
  use crate::core::logging::create_console_logger;
  use std::sync::atomic::{AtomicU64, Ordering};
  use std::sync::Arc;

  static COUNTER: AtomicU64 = AtomicU64::new(0);

  fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-handle-test-{label}-{}-{}",
      std::process::id(),
      COUNTER.fetch_add(1, Ordering::SeqCst)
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

  /// Without its completion channel a detached close cannot be proven
  /// finished, so a reopen must refuse instead of spawning a second owner of
  /// the same SQLite file, and the refusal persists.
  #[tokio::test]
  async fn a_detached_close_without_its_channel_refuses_reopen() {
    let dir = temp_dir("t1");
    let worker = start_worker(&dir).await;
    {
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Detached;
    }

    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("a detached close without its channel must refuse");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
    assert_eq!(
      *worker.lifecycle.lock().expect("lifecycle"),
      LifecycleState::DetachedUnconfirmed
    );

    let err = worker
      .reopen(Duration::from_millis(100))
      .await
      .expect_err("the refusal persists");
    assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");

    // Restore the real lifecycle and close the live worker.
    {
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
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
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Reopening;
    }
    worker.settle_join_error();
    assert_eq!(
      *worker.lifecycle.lock().expect("lifecycle"),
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
    if let Ok(mut sender) = worker.sender.lock() {
      let _ = sender.take();
    }
    let worker_thread = worker.handle.lock().ok().and_then(|mut guard| guard.take());
    if let Some((handle, _done)) = worker_thread {
      let _ = handle.join();
    }
    {
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
    }
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A `Reopening` decision must leave the lifecycle in `Reopening` (only
  /// `Spawn` may do that), so a concurrent caller waits instead of spawning.
  #[tokio::test]
  async fn a_running_state_without_a_handle_enters_reopening_before_spawn() {
    let dir = temp_dir("t3");
    let worker = start_worker(&dir).await;
    let taken = worker.handle.lock().ok().and_then(|mut guard| guard.take());
    assert!(taken.is_some());

    let transition = worker
      .decide_reopen(Instant::now(), Duration::from_secs(1))
      .await
      .expect("decides");
    assert!(matches!(transition, Transition::Spawn));
    assert_eq!(
      *worker.lifecycle.lock().expect("lifecycle"),
      LifecycleState::Reopening
    );

    // Clean up: stop admission, join the still-running thread.
    if let Ok(mut sender) = worker.sender.lock() {
      let _ = sender.take();
    }
    if let Some((handle, _done)) = taken {
      let _ = handle.join();
    }
    {
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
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
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::DetachedUnconfirmed;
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
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Closing;
    }
    let waker = {
      let worker = worker.clone();
      tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut state = worker.lifecycle.lock().expect("lifecycle");
        *state = LifecycleState::Closed;
        worker.lifecycle_changed.notify_waiters();
      })
    };

    let started = Instant::now();
    // `decide_reopen` returns `Wait` after one wait iteration (the loop lives
    // in `reopen`), so drive it until it decides.
    let mut transition = worker
      .decide_reopen(started, Duration::from_secs(2))
      .await
      .expect("decides");
    let mut rounds = 0;
    while matches!(transition, Transition::Wait) {
      rounds += 1;
      assert!(rounds < 100, "the wait never settled");
      transition = worker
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
      *worker.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
    }
    let close = worker.close(Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }
}
