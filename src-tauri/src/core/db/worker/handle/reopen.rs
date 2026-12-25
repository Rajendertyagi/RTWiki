use super::super::thread::{join_bounded, wait_for_detached};
use super::super::{LifecycleState, OpenMode, WorkerCore};
use super::lifecycle::{JoinSettlement, StartupSettlement};
use super::Transition;
use crate::core::error::{CoreError, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};

impl WorkerCore {
  pub(super) async fn reopen(self: &Arc<Self>, close_deadline: Duration) -> Result<()> {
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
            settlement.settle_after_join(detached, close.clone());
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
            settlement.settle_after_join(still_running, close.clone());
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
  pub(super) async fn reopen_fenced(self: &Arc<Self>, close_deadline: Duration) -> Result<()> {
    self.reopen_fenced_holding(close_deadline, ()).await.0
  }

  pub(super) async fn reopen_fenced_holding<G: Send + 'static>(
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
            settlement.settle_after_join(detached, close.clone());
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
            settlement.settle_after_join(still_running, close.clone());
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
  pub(super) fn enable_serving(&self) -> Result<()> {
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
  pub(super) async fn decide_reopen(
    &self,
    started: Instant,
    close_deadline: Duration,
  ) -> Result<Transition> {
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
  pub(super) async fn spawn_and_wait_async(self: &Arc<Self>) -> Result<()> {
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
}
