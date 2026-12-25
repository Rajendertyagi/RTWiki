use super::super::thread::join_bounded;
use super::super::{CloseResult, LifecycleState, WorkerCore};
use super::lifecycle::JoinSettlement;
use super::Transition;
use crate::core::db::checkpoint::FullSaveResult;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl WorkerCore {
  pub(super) async fn close(self: &Arc<Self>, deadline: Duration) -> CloseResult {
    self.close_holding(deadline, ()).await.0
  }

  pub(super) async fn close_holding<G: Send + 'static>(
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
          return (self.read_last_close_or_unrecorded(), guard);
        }
        Transition::Join(worker) => {
          // Whatever was left of the deadline after waiting for another
          // transition is what this join may use: the whole call stays bounded.
          let remaining = deadline
            .checked_sub(started.elapsed())
            .unwrap_or(Duration::ZERO);
          // Establish RAII worker ownership BEFORE `spawn_blocking` (`F2`): if
          // the blocking task is cancelled before starting, `JoinSettlement::drop`
          // restores `worker` to `detached_close` and returns to `Detached`.
          let mut settlement = JoinSettlement::new(Arc::clone(self), worker);
          let held = guard.take();
          return match tokio::task::spawn_blocking(move || {
            let (handle, done) = settlement
              .take_worker()
              .expect("JoinSettlement owns WorkerThread");
            let (close, detached) = join_bounded(handle, done, remaining);
            settlement.settle_after_join(detached, close.clone());
            (close, held)
          })
          .await
          {
            Ok((close, held)) => (close, held),
            Err(_) => (
              CloseResult {
                full_save: FullSaveResult::failure("database worker shutdown task failed"),
                closed: false,
              },
              None,
            ),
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
          Some(worker) => {
            // Claim the settlement like any other transition: a second
            // caller must wait on Notify, not conclude the handle is lost.
            *state = LifecycleState::Closing;
            return Ok(Transition::Join(worker));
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
}
