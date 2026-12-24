//! The restore admission gate (`P2-T6`, Group A, plan §8/§9.2).
//!
//! One process-wide gate owns restore admission and the settlement phase of
//! the single restore task:
//!
//! - **Admit or refuse restores across shutdown.** Admission has exactly two
//!   phases, [`RestoreAdmission::Running`] and [`RestoreAdmission::Stopped`]:
//!   there is no `Quiescing` state and nothing is ever observed stranded
//!   between closure and commitment. A shutdown closes admission first and
//!   then waits (bounded) for an already-admitted restore to settle. A restore
//!   that arrives after admission closed is refused instead of queued.
//!   [`ShutdownBarrier`] is the only thing that reopens admission, and only
//!   when it was constructed by the attempt that closed it and was never
//!   committed.
//! - **One authoritative settlement owner.** The restore task's
//!   `JoinHandle` lives in a separate async mutex "handle slot" on the gate;
//!   admission and settlement ownership are observed through this one
//!   `GateState`, never a second place. Phase changes are published as
//!   [`GatePhase`] through a `watch` sender, with every write made under the
//!   same `GateState` critical section as the decision it reports (`NEW-8`).
//! - **Blocking work is counted, never assumed.** Tokio 1.53.1 documents that
//!   a started `spawn_blocking` task cannot be aborted, so a cancelled
//!   restore task must not be treated as done while its blocking body still
//!   runs (`R10-C1`). [`RestoreBlockingGuard`] is constructed **before**
//!   every `spawn_blocking` and moved into the closure;
//!   [`RestoreGate::wait_blocking_idle`] waits on the count's `watch`, which
//!   retains the latest value and never loses a wakeup.
//! - **Publish the swap window.** While the database file is actually being
//!   moved and copied, the shell's synchronous settings reads/writes must not
//!   open the database. They fail fast while [`RestoreGate::is_swapping`] is
//!   set and fall back to their remembered values.
//!
//! The state is a [`std::sync::Mutex`] plus a [`tokio::sync::Notify`]: the
//! mutex is only held for the state transition (never across an `.await`),
//! and every waiter registers with `Notified::enable()` while still holding
//! it, so a change between the check and the await cannot be lost.
//!
//! [`ShutdownOutcome::Deferred`]: crate::shell::lifecycle::ShutdownOutcome::Deferred

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tokio::time::{timeout_at, Instant};

use super::operation::RestoreSettlement;

/// The admission phase of the restore gate. Only two phases exist: there is
/// no `Quiescing` state, so nothing is ever observed stranded between
/// admission closure and commitment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreAdmission {
  /// New restores may be admitted. One runs at a time; another waits behind it.
  Running,
  /// The shutdown sequence has begun. Terminal: admission never reopens.
  Stopped,
}

/// Why a restore was refused admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreRefused {
  /// The phase that refused it (always `Stopped`).
  pub admission: RestoreAdmission,
}

/// A restore is already running or its settlement has not been cleared: the
/// request is refused immediately (409) and nothing is spawned - restores
/// never queue (`NF-1`, `NEW-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreStillRunning {
  pub restore_in_progress: bool,
}

/// The published settlement phase of the single restore task. Written only
/// under the same `GateState` critical section as the decision it reports, and
/// always through `watch::Sender::send_replace` (which stores the value even
/// with zero receivers; `send` would fail and lose it).
#[derive(Debug, Clone, PartialEq)]
pub enum GatePhase {
  /// No restore is settling. `last` carries the most recent settlement (or
  /// the one recorded by startup reconciliation) so a `NeedsRecovery` is not
  /// lost when the gate goes idle (`F3`).
  Idle { last: Option<RestoreSettlement> },
  /// A restore task is running its pipeline.
  Restoring,
  /// The restore outcome is decided; durable history and publication are in
  /// progress. Not a settled phase: shutdown waits for `Settled`/`Idle`.
  Settling,
  /// The restore is final. `settlement` is the **effective** value returned
  /// by `finish_restore_operation`, never the optimistic decided value.
  Settled { settlement: RestoreSettlement },
}

impl GatePhase {
  /// Whether shutdown may proceed past this phase. `Settling` is not settled.
  pub fn is_settled(&self) -> bool {
    matches!(self, Self::Settled { .. } | Self::Idle { .. })
  }
}

#[derive(Debug)]
struct GateState {
  admission: RestoreAdmission,
  /// Admission was closed by an uncommitted shutdown attempt (waiting for the
  /// admitted restore). The barrier reopens admission only while this is set.
  closed_uncommitted: bool,
  in_restore: bool,
  swapping: bool,
  /// The most recent settlement, published with `Idle { last }`.
  last_settlement: Option<RestoreSettlement>,
}

struct GateInner {
  state: Mutex<GateState>,
  changed: Notify,
  /// The single restore task's handle. A separate async mutex: the route
  /// locks this **before** `GateState` and never the reverse, and never holds
  /// it across an `.await` together with `GateState`.
  handle_slot: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
  phase_tx: watch::Sender<GatePhase>,
  /// The number of live `spawn_blocking` bodies this restore started.
  /// Incremented by [`RestoreBlockingGuard`] **before** the spawn and
  /// decremented when the guard drops (panic included).
  blocking_active: watch::Sender<usize>,
}

/// The gate handle. Cloning shares the same process-wide state, so a test can
/// construct an isolated gate while production uses [`restore_gate`].
#[derive(Clone)]
pub struct RestoreGate {
  inner: Arc<GateInner>,
}

/// Held for the whole restore; marks it in progress.
pub struct RestoreGuard<'a> {
  gate: &'a RestoreGate,
}

/// Held for the file swap only; marks it in progress.
pub struct SwapGuard<'a> {
  gate: &'a RestoreGate,
}

/// Counts one live `spawn_blocking` body of the restore pipeline.
///
/// Construct it **before** `tokio::task::spawn_blocking` and move it into the
/// closure: a restore task cancelled between the spawn call and the closure's
/// first poll still leaves the count raised, so `wait_blocking_idle()` cannot
/// observe zero while blocking work is queued or running (`R10-C1`).
pub struct RestoreBlockingGuard {
  gate: RestoreGate,
}

/// The admission barrier a shutdown holds from the moment it closes
/// admission until the sequence ends.
///
/// Dropped **uncommitted** (a shutdown that returns `Deferred`) it reopens
/// admission when it is the barrier that closed it. Once [`commit`] has been
/// called it does nothing on drop: `Stopped` is terminal. `Drop` never takes
/// the handle-slot lock.
///
/// [`commit`]: ShutdownBarrier::commit
pub struct ShutdownBarrier<'a> {
  gate: &'a RestoreGate,
  owns_admission: bool,
  committed: bool,
}

impl RestoreGate {
  pub fn new() -> Self {
    let (phase_tx, _) = watch::channel(GatePhase::Idle { last: None });
    let (blocking_tx, _) = watch::channel(0usize);
    Self {
      inner: Arc::new(GateInner {
        state: Mutex::new(GateState {
          admission: RestoreAdmission::Running,
          closed_uncommitted: false,
          in_restore: false,
          swapping: false,
          last_settlement: None,
        }),
        changed: Notify::new(),
        handle_slot: tokio::sync::Mutex::new(None),
        phase_tx,
        blocking_active: blocking_tx,
      }),
    }
  }

  fn lock_state(&self) -> MutexGuard<'_, GateState> {
    self
      .inner
      .state
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
  }

  /// Acquires the gate for one restore.
  ///
  /// Waits behind another restore while admission is open, but is **refused**
  /// once shutdown has closed admission: it must never be queued to start
  /// after the shutdown's idle wait. The error is the typed refusal every
  /// caller maps to its own contract.
  pub async fn acquire(&self) -> Result<RestoreGuard<'_>, RestoreRefused> {
    loop {
      let notified = self.inner.changed.notified();
      tokio::pin!(notified);
      {
        let mut state = self.lock_state();
        match state.admission {
          RestoreAdmission::Running => {
            if !state.in_restore {
              state.in_restore = true;
              return Ok(RestoreGuard { gate: self });
            }
            // Another restore holds the permit: register before releasing the
            // lock so its release (or a closure of admission) cannot be missed.
            notified.as_mut().enable();
          }
          admission => return Err(RestoreRefused { admission }),
        }
      }
      notified.await;
    }
  }

  /// Non-blocking admission: the first action of the spawned restore task.
  /// Never queues, so the slot-first registration cannot leave a task parked
  /// behind a permit it was refused.
  pub fn try_acquire(&self) -> Result<RestoreGuard<'_>, RestoreRefused> {
    let mut state = self.lock_state();
    match state.admission {
      RestoreAdmission::Running if !state.in_restore => {
        state.in_restore = true;
        Ok(RestoreGuard { gate: self })
      }
      _ => Err(RestoreRefused {
        admission: state.admission,
      }),
    }
  }

  /// Reserves the handle slot for one restore task. The route locks this
  /// **first** (`try_lock`, never `lock().await`): when a restore task's handle
  /// is already stored and unfinished, the request is refused immediately
  /// (409) and nothing is spawned - restores never queue. A handle whose task
  /// has finished is stale: it is cleared here so the next restore is not
  /// blocked by it. The caller then spawns the task and stores its handle with
  /// no `.await` in between, and drops the reservation guard.
  pub fn try_reserve_handle_slot(
    &self,
  ) -> Result<tokio::sync::MutexGuard<'_, Option<tokio::task::JoinHandle<()>>>, RestoreStillRunning>
  {
    match self.inner.handle_slot.try_lock() {
      Ok(mut guard) => {
        if let Some(handle) = guard.as_ref() {
          if !handle.is_finished() {
            return Err(RestoreStillRunning {
              restore_in_progress: true,
            });
          }
          // The previous task finished: its handle is stale history, not an
          // in-flight restore.
          *guard = None;
        }
        Ok(guard)
      }
      Err(_) => Err(RestoreStillRunning {
        restore_in_progress: true,
      }),
    }
  }

  /// The current admission phase.
  pub fn admission(&self) -> RestoreAdmission {
    self.lock_state().admission
  }

  /// Bounded join of the single restore task. The slot lock is taken first
  /// (the shutdown owner's lock order is handle slot -> `GateState`; it never
  /// locks the slot while holding `GateState`). `Ok(true)` means the join
  /// finished within `budget`; `Ok(false)` means it timed out, and the live
  /// handle is left in the slot (a `TimedOut` join is never completion).
  pub async fn join_restore_task(
    &self,
    budget: Duration,
  ) -> Result<bool, tokio::sync::TryLockError> {
    let mut slot = self.inner.handle_slot.lock().await;
    let Some(handle) = slot.as_mut() else {
      return Ok(true);
    };
    Ok(tokio::time::timeout(budget, &mut *handle).await.is_ok())
  }

  /// Whether a restore currently holds the permit.
  pub fn is_restore_in_progress(&self) -> bool {
    self.lock_state().in_restore
  }

  /// Whether the file swap is running right now (see the module docs).
  pub fn is_swapping(&self) -> bool {
    self.lock_state().swapping
  }

  /// The published settlement phase.
  pub fn phase(&self) -> GatePhase {
    self.inner.phase_tx.borrow().clone()
  }

  /// A receiver for [`phase`](Self::phase). The watch retains the latest
  /// value, so a publish between a read and the await is never lost.
  pub fn phase_rx(&self) -> watch::Receiver<GatePhase> {
    self.inner.phase_tx.subscribe()
  }

  /// Publishes a phase. Callers hold the `GateState` lock when they decide a
  /// transition (`NEW-8`); `send_replace` stores the value even with zero
  /// receivers.
  fn publish(&self, phase: GatePhase) {
    let _ = self.inner.phase_tx.send_replace(phase);
  }

  /// Publishes [`GatePhase::Idle`] carrying the **last settlement recorded so
  /// far**: the most recent published settlement, or a value the caller hands
  /// in (a settlement recorded by the shutdown owner after the task's handle
  /// was joined). A refusal that settles nothing preserves the previous
  /// `last` rather than clearing it (`F3`).
  pub fn publish_idle_with(&self, recorded: Option<RestoreSettlement>) {
    if recorded.is_some() {
      self.lock_state().last_settlement = recorded;
    }
    let last = self.lock_state().last_settlement.clone();
    self.publish(GatePhase::Idle { last });
  }

  /// Publishes [`GatePhase::Restoring`] (called with the permit held).
  pub fn publish_restoring(&self) {
    let _guard = self.lock_state();
    self.publish(GatePhase::Restoring);
  }

  /// Publishes [`GatePhase::Settling`]: the outcome is decided and durable
  /// history is in progress.
  pub fn publish_settling(&self) {
    let _guard = self.lock_state();
    self.publish(GatePhase::Settling);
  }

  /// Publishes the terminal [`GatePhase::Settled`] with the **effective**
  /// settlement (the value `finish_restore_operation` returned), under the
  /// same critical section.
  pub fn publish_settled(&self, settlement: RestoreSettlement) {
    let mut state = self.lock_state();
    state.last_settlement = Some(settlement.clone());
    self.publish(GatePhase::Settled { settlement });
  }

  /// Publishes [`GatePhase::Idle`] carrying the most recent settlement, so a
  /// `NeedsRecovery` survives the release of settlement ownership (`F3`).
  pub fn publish_idle(&self) {
    let last = self.lock_state().last_settlement.clone();
    self.publish(GatePhase::Idle { last });
  }

  /// Marks the file swap as running. Only called while holding a
  /// [`RestoreGuard`] in production; public so the settings fail-fast path
  /// can be tested with an isolated gate.
  pub fn begin_swap(&self) -> SwapGuard<'_> {
    self.lock_state().swapping = true;
    SwapGuard { gate: self }
  }

  /// Registers one live `spawn_blocking` body **before** the spawn and
  /// decrements when the guard drops (panic included). Every write uses
  /// `send_modify`/`send_replace`, never `send` (R9-F6).
  pub fn begin_blocking(&self) -> RestoreBlockingGuard {
    self
      .inner
      .blocking_active
      .send_modify(|count| *count = count.saturating_add(1));
    RestoreBlockingGuard { gate: self.clone() }
  }

  /// Waits until no restore `spawn_blocking` body is live. The watch retains
  /// the latest value, so a decrement between a read and this wait cannot be
  /// lost (a bare `Notify` await could).
  pub async fn wait_blocking_idle(&self) {
    let mut rx = self.inner.blocking_active.subscribe();
    // A `wait_for` on a `watch::Receiver` is cancel-safe and never spins.
    while *rx.borrow_and_update() != 0 {
      let _ = rx.changed().await;
    }
  }

  /// The number of live `spawn_blocking` bodies of the restore pipeline
  /// ([`RestoreBlockingGuard`]s registered before their spawn). Exposed so a
  /// test can assert the count is raised before the body runs.
  pub fn blocking_active(&self) -> usize {
    *self.inner.blocking_active.borrow()
  }

  /// Atomically closes admission and waits at most `wait` for an
  /// already-admitted restore to settle, returning the barrier the shutdown
  /// holds for the rest of its sequence.
  ///
  /// The barrier is uncommitted while it is only waiting or idle: dropping it
  /// reopens admission, which is what a shutdown that returns `Deferred` does.
  /// [`ShutdownBarrier::commit`] must be called before the sequence starts
  /// stopping the listener or closing the database; from then on admission is
  /// terminal.
  ///
  /// `Err` means a restore outlasted the wait. Admission has then been
  /// reopened (when this attempt owned it) and the caller must not stop
  /// anything.
  pub async fn begin_shutdown(
    &self,
    wait: Duration,
  ) -> Result<ShutdownBarrier<'_>, RestoreStillRunning> {
    let deadline = Instant::now() + wait;
    // Admission closure and the barrier are one authoritative boundary: the
    // state flip happens under the sync lock before the first `.await`, so no
    // restore can be admitted after this call returns (P2-T6, R10-H3).
    let owns_admission = {
      let mut state = self.lock_state();
      match state.admission {
        RestoreAdmission::Running => {
          state.admission = RestoreAdmission::Stopped;
          state.closed_uncommitted = true;
          true
        }
        RestoreAdmission::Stopped => false,
      }
    };
    if owns_admission {
      // Wake restores queued behind the active one now, so they are refused
      // at once instead of after the restore releases (the check-then-act
      // gap this barrier replaces).
      self.inner.changed.notify_waiters();
    }
    loop {
      let notified = self.inner.changed.notified();
      tokio::pin!(notified);
      {
        let state = self.lock_state();
        if !state.in_restore {
          let committed = state.admission == RestoreAdmission::Stopped && !state.closed_uncommitted;
          return Ok(ShutdownBarrier {
            gate: self,
            owns_admission,
            committed,
          });
        }
        notified.as_mut().enable();
      }
      if timeout_at(deadline, notified).await.is_err() {
        let reopen = {
          let mut state = self.lock_state();
          // The deadline can expire exactly as the restore finishes: check
          // the state again before reporting a deferral.
          if !state.in_restore {
            let committed =
              state.admission == RestoreAdmission::Stopped && !state.closed_uncommitted;
            return Ok(ShutdownBarrier {
              gate: self,
              owns_admission,
              committed,
            });
          }
          if owns_admission && state.closed_uncommitted {
            state.admission = RestoreAdmission::Running;
            state.closed_uncommitted = false;
            true
          } else {
            false
          }
        };
        if reopen {
          self.inner.changed.notify_waiters();
        }
        return Err(RestoreStillRunning {
          restore_in_progress: true,
        });
      }
    }
  }
}

impl ShutdownBarrier<'_> {
  /// Makes the shutdown terminal: admission is `Stopped` and never reopens.
  /// Called before the sequence stops the listener or closes the database.
  pub fn commit(&mut self) {
    if self.committed {
      return;
    }
    self.committed = true;
    {
      let mut state = self.gate.lock_state();
      state.admission = RestoreAdmission::Stopped;
      state.closed_uncommitted = false;
    }
    self.gate.inner.changed.notify_waiters();
  }

  pub fn is_committed(&self) -> bool {
    self.committed
  }
}

impl Default for RestoreGate {
  fn default() -> Self {
    Self::new()
  }
}

impl std::fmt::Debug for RestoreGuard<'_> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RestoreGuard").finish_non_exhaustive()
  }
}

impl Drop for RestoreGuard<'_> {
  fn drop(&mut self) {
    {
      let mut state = self.gate.lock_state();
      state.in_restore = false;
    }
    // Wake the shutdown waiting on this permit (and any queued restore).
    self.gate.inner.changed.notify_waiters();
  }
}

impl Drop for RestoreBlockingGuard {
  fn drop(&mut self) {
    self
      .gate
      .inner
      .blocking_active
      .send_modify(|count| *count = count.saturating_sub(1));
  }
}

impl Drop for SwapGuard<'_> {
  fn drop(&mut self) {
    self.gate.lock_state().swapping = false;
  }
}

impl Drop for ShutdownBarrier<'_> {
  fn drop(&mut self) {
    if self.committed || !self.owns_admission {
      return;
    }
    // Reopens admission only for an uncommitted, self-owned closure. Never
    // takes the handle-slot lock (NR6).
    let reopened = {
      let mut state = self.gate.lock_state();
      if state.closed_uncommitted {
        state.admission = RestoreAdmission::Running;
        state.closed_uncommitted = false;
        true
      } else {
        false
      }
    };
    if reopened {
      self.gate.inner.changed.notify_waiters();
    }
  }
}

/// The one gate this process uses.
pub fn restore_gate() -> &'static RestoreGate {
  static GATE: OnceLock<RestoreGate> = OnceLock::new();
  GATE.get_or_init(RestoreGate::new)
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::future::Future;
  use std::pin::pin;
  use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
  use std::sync::Arc as StdArc;
  use std::task::{Context, Wake, Waker};
  use std::time::Duration as StdDuration;

  use crate::features::backup::restore_service::types::RestoreOutcome;

  /// A waker that wakes immediately and records the wake, so a test can prove
  /// the wait registered itself and is parked on the watch.
  #[derive(Clone)]
  struct CountingWaker(StdArc<AtomicUsize>);

  impl Wake for CountingWaker {
    fn wake(self: StdArc<Self>) {
      self.wake_by_ref();
    }
    fn wake_by_ref(self: &StdArc<Self>) {
      self.0.fetch_add(1, AtomicOrdering::SeqCst);
    }
  }

  fn settled_ok() -> RestoreSettlement {
    RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: std::path::PathBuf::from("unused"),
    })
  }

  fn settled_needs_recovery() -> RestoreSettlement {
    RestoreSettlement::NeedsRecovery {
      detail: "interrupted".to_string(),
    }
  }

  /// Polls a future once and asserts it parks (never completes), then returns
  /// the pinned future so the caller can drop the guard and re-await it.
  fn poll_once_is_parked<F>(futures: &mut std::pin::Pin<&mut F>, why: &str)
  where
    F: Future + ?Sized,
  {
    let counter = StdArc::new(AtomicUsize::new(0));
    let waker = Waker::from(StdArc::new(CountingWaker(StdArc::clone(&counter))));
    let mut cx = Context::from_waker(&waker);
    assert!(
      futures.as_mut().poll(&mut cx).is_pending(),
      "{why}: the wait completed instead of parking"
    );
    assert_eq!(
      counter.load(AtomicOrdering::SeqCst),
      0,
      "{why}: the wait woke itself while it should still be parked"
    );
  }

  /// `R10-C1` pre-spawn guard: the count is raised **before** the
  /// `spawn_blocking` is constructed (constructing the guard is the only
  /// observable step; the guard is then moved into the closure). A guard that
  /// is dropped - including by a panic - decrements, and `wait_blocking_idle`
  /// observes zero only when every registered body is gone.
  #[tokio::test]
  async fn a_blocking_guard_raises_the_count_before_spawn_and_lowers_it_on_drop() {
    let gate = RestoreGate::new();
    assert_eq!(gate.blocking_active(), 0);

    // Construct BEFORE the spawn, then move into the closure - the exact
    // pattern every restore `spawn_blocking` site follows.
    let guard = gate.begin_blocking();
    assert_eq!(
      gate.blocking_active(),
      1,
      "the count is raised before the spawn call, never inside the closure"
    );
    let body = tokio::task::spawn_blocking(move || {
      let _blocking = guard;
      1usize
    });
    let value = tokio::time::timeout(StdDuration::from_secs(10), body)
      .await
      .expect("the blocking body finished")
      .expect("the blocking body did not panic");
    assert_eq!(value, 1);
    assert_eq!(gate.blocking_active(), 0, "the guard dropped with the body");
    // A wait made after everything is already idle returns at once.
    tokio::time::timeout(StdDuration::from_secs(1), gate.wait_blocking_idle())
      .await
      .expect("an idle gate is idle at once");
  }

  /// The `Drop` of a `RestoreBlockingGuard` is the deterministic release path:
  /// however the body exits (normally, by cancellation, by panic - a blocking
  /// task's panic aborts the process in production), the guard is dropped and
  /// the count returns to zero. A stranding shutdown is impossible.
  #[tokio::test]
  async fn dropping_the_guard_releases_the_count_and_wakes_the_wait() {
    let gate = RestoreGate::new();
    let guard = gate.begin_blocking();
    assert_eq!(gate.blocking_active(), 1);
    // Park a waiter first: the wake must be delivered, not just observed later.
    let mut waiter = pin!(gate.wait_blocking_idle());
    poll_once_is_parked(&mut waiter, "a live guard");
    drop(guard);
    tokio::time::timeout(StdDuration::from_secs(10), waiter)
      .await
      .expect("the drop wakes the wait");
    assert_eq!(gate.blocking_active(), 0);
  }

  /// `wait_blocking_idle` never loses a wakeup: a decrement that lands between
  /// the wait's read and its poll is still observed, because the count is a
  /// `watch` and `changed()` re-checks the stored value.
  #[tokio::test]
  async fn wait_blocking_idle_observes_a_decrement_that_lands_before_the_wait() {
    let gate = RestoreGate::new();
    let guard = gate.begin_blocking();
    let mut waiter = pin!(gate.wait_blocking_idle());
    poll_once_is_parked(&mut waiter, "one live guard");
    // Drop the guard: the decrement lands between polls, exactly the race the
    // watch exists to survive.
    drop(guard);
    tokio::time::timeout(StdDuration::from_secs(10), waiter)
      .await
      .expect("the decrement wakes the wait even when it landed between reads");
    assert_eq!(gate.blocking_active(), 0);
  }

  /// `R10-C1` shutdown contract: while a blocking body is registered, the wait
  /// stays parked; the moment every guard drops, it completes. A shutdown must
  /// never reconcile the ledger while a blocking writer is still running.
  #[tokio::test]
  async fn wait_blocking_idle_parks_until_every_registered_body_is_gone() {
    let gate = RestoreGate::new();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let guard = gate.begin_blocking();
    let body = tokio::task::spawn_blocking(move || {
      let _blocking = guard;
      let _ = entered_tx.send(());
      let _ = release_rx.recv();
    });
    // Yield until the body has entered (bounded, no sleeps).
    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(
        tokio::time::Instant::now() < deadline,
        "the blocking body never entered"
      );
      tokio::task::yield_now().await;
    }
    assert_eq!(gate.blocking_active(), 1);

    // The wait is parked while the guard is live.
    let mut waiter = pin!(gate.wait_blocking_idle());
    poll_once_is_parked(&mut waiter, "a live guard parks the shutdown wait");

    release_tx.send(()).expect("release the body");
    tokio::time::timeout(StdDuration::from_secs(10), waiter)
      .await
      .expect("the wait completes once the body exits");
    tokio::time::timeout(StdDuration::from_secs(10), body)
      .await
      .expect("the body finished")
      .expect("the body did not panic");
    assert_eq!(gate.blocking_active(), 0);
  }

  /// Slot-first registration: while a live handle occupies the slot, a second
  /// reservation is refused and nothing is spawned (`NF-1`, `NEW-1`). A
  /// finished handle is stale history: the next reservation clears it.
  #[tokio::test]
  async fn the_handle_slot_refuses_a_live_task_and_clears_a_finished_one() {
    let gate = RestoreGate::new();
    let handle = tokio::spawn(std::future::ready(()));
    {
      let mut slot = gate
        .try_reserve_handle_slot()
        .expect("the first reservation is free");
      *slot = Some(handle);
    }
    // A live handle: refused immediately, nothing spawned.
    assert!(
      gate
        .try_reserve_handle_slot()
        .expect_err("a live handle occupies the slot")
        .restore_in_progress
    );
    // Let the trivial task run to completion (a bounded yield, never a sleep).
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    // A finished handle is cleared, not refused: the next registration takes it.
    let slot = gate
      .try_reserve_handle_slot()
      .expect("a finished handle is cleared for the next registration");
    assert!(slot.is_none(), "the stale handle was cleared");
  }

  /// A reservation whose guard is held across an `.await` blocks the second
  /// reservation (the route holds it from before the spawn until the handle is
  /// stored): the lock order `handle slot -> GateState` is the only order that
  /// exists.
  #[tokio::test]
  async fn a_held_reservation_blocks_the_next_one_until_it_is_dropped() {
    let gate = RestoreGate::new();
    let held = gate
      .try_reserve_handle_slot()
      .expect("the first reservation succeeds");
    // The guard is an async `MutexGuard`: holding it across an await keeps the
    // slot unavailable to every other reader.
    tokio::task::yield_now().await;
    assert!(
      gate
        .try_reserve_handle_slot()
        .expect_err("the held reservation still occupies the slot")
        .restore_in_progress
    );
    drop(held);
    assert!(
      gate.try_reserve_handle_slot().is_ok(),
      "dropping the reservation frees the slot"
    );
  }

  /// `F3` publication rule: `Idle { last }` preserves the last settlement -
  /// a `NeedsRecovery` survives the release of settlement ownership, and a
  /// caller-supplied value (recorded after the join) is stored.
  #[tokio::test]
  async fn idle_publishing_preserves_the_last_settlement() {
    let gate = RestoreGate::new();
    let mut rx = gate.phase_rx();
    let last_settlement = {
      gate.publish_settled(settled_ok());
      assert!(matches!(gate.phase(), GatePhase::Settled { .. }));

      // A bare `publish_idle` keeps the last settlement recorded.
      gate.publish_idle();
      match gate.phase() {
        GatePhase::Idle { last } => {
          assert!(
            matches!(
              last,
              Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
            ),
            "the last settlement is preserved: {last:?}"
          );
          last.clone()
        }
        other => panic!("expected Idle, got {other:?}"),
      }
    };
    assert!(matches!(
      last_settlement,
      Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
    ));

    // A caller-supplied value replaces it.
    gate.publish_idle_with(Some(settled_needs_recovery()));
    {
      let phase = rx.borrow_and_update().clone();
      match phase {
        GatePhase::Idle { last } => {
          assert!(
            matches!(last, Some(RestoreSettlement::NeedsRecovery { .. })),
            "the supplied settlement is stored: {last:?}"
          );
        }
        other => panic!("expected Idle, got {other:?}"),
      }
    }
  }

  /// `Settling` is never settled: only `Settled { .. }` or `Idle { .. }` let a
  /// shutdown proceed.
  #[test]
  fn settling_is_not_settled() {
    assert!(!GatePhase::Settling.is_settled());
    assert!(!GatePhase::Restoring.is_settled());
    assert!(GatePhase::Settled {
      settlement: settled_ok()
    }
    .is_settled());
    assert!(GatePhase::Idle { last: None }.is_settled());
  }

  /// Admission closure is immediate and there is no `Quiescing` state: the
  /// barrier's drop reopens only its own uncommitted closure.
  #[tokio::test]
  async fn an_uncommitted_barrier_reopens_and_a_committed_one_never_does() {
    let gate = RestoreGate::new();
    {
      let barrier = gate
        .begin_shutdown(StdDuration::from_secs(1))
        .await
        .expect("admission closes");
      assert_eq!(gate.admission(), RestoreAdmission::Stopped);
      assert!(!barrier.is_committed());
    }
    assert_eq!(
      gate.admission(),
      RestoreAdmission::Running,
      "the uncommitted barrier reopens admission"
    );

    let mut barrier = gate
      .begin_shutdown(StdDuration::from_secs(1))
      .await
      .expect("admission closes again");
    barrier.commit();
    drop(barrier);
    assert_eq!(
      gate.admission(),
      RestoreAdmission::Stopped,
      "a committed barrier never reopens"
    );
  }
}
