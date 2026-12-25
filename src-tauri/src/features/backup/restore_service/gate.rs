//! The restore admission and settlement gate (`P2-T6`, Group A, plan §8/§9.2).
//!
//! One process-wide gate owns restore admission, the active restore operation
//! and settlement ownership in one `std::sync::Mutex<GateState>`:
//!
//! - **Admission is `Running` or `Stopped` only** (no `Quiescing`).
//! - **Native settlement ownership never releases on `Drop`.** A native task
//!   claims admission through [`RestoreGate::try_acquire`], which sets
//!   `settlement_owned` and publishes [`GatePhase::Restoring`] in the same
//!   critical section. Dropping [`RestoreGuard`] for a native owner (including
//!   task unwind/cancellation) never clears `settlement_owned`, `in_restore` or
//!   `GatePhase`; only explicit release (`settle_and_release` / `release_to_idle`)
//!   or four-case ledger reconciliation releases ownership. Legacy `acquire()`
//!   permits (`settlement_owner: false`) keep plain permit-drop semantics until
//!   `perform.rs` is deleted at Activation Cleanup.
//! - **Every `GatePhase` write happens under the `GateState` lock.** The private
//!   `publish_locked` helper takes `&GateState`, so callers must hold the lock
//!   when `send_replace` runs (`NEW-8`).
//! - **One handle slot, never double-polled.** `handle_slot` is a
//!   `tokio::sync::Mutex<Option<JoinHandle<()>>>`. Lock order with `GateState`
//!   is `handle slot -> GateState` (never reversed). A handle is removed from
//!   the slot before awaiting it (never put back after `Ready`) or joined in
//!   place and removed synchronously upon completion. An unreconciled panicked
//!   handle is never dropped by registration.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tokio::time::{timeout, timeout_at, Instant};

use super::operation::{
  reconcile_interrupted_restore, record_completed_status, RestoreOperation, RestoreSettlement,
};
use crate::core::db::DbWorker;

/// Cadence for waking a barrier loop to inspect the handle slot (watch and
/// `Notify` changes wake immediately; this only bounds handle-slot discovery).
const BARRIER_SLOT_CHECK_INTERVAL: Duration = Duration::from_millis(25);
/// Bounded slice for joining a finished handle in one barrier pass.
const RECONCILE_SLICE_BUDGET: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreAdmission {
  Running,
  Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreRefused {
  pub admission: RestoreAdmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreStillRunning {
  pub restore_in_progress: bool,
}

/// The published settlement phase. Written only through `publish_locked`
/// under `GateState` and always via `watch::Sender::send_replace`.
#[derive(Debug, Clone, PartialEq)]
pub enum GatePhase {
  Idle { last: Option<RestoreSettlement> },
  Restoring,
  Settling,
  Settled { settlement: RestoreSettlement },
}

impl GatePhase {
  pub fn is_settled(&self) -> bool {
    matches!(self, Self::Settled { .. } | Self::Idle { .. })
  }

  /// The one settlement reader for the exit class: `Settled` carries the
  /// decision, `Idle { last }` carries the last recorded settlement after
  /// ownership release (`L-A1`).
  pub fn last_settlement(&self) -> Option<&RestoreSettlement> {
    match self {
      Self::Settled { settlement } => Some(settlement),
      Self::Idle { last } => last.as_ref(),
      Self::Restoring | Self::Settling => None,
    }
  }
}

struct GateState {
  admission: RestoreAdmission,
  closed_uncommitted: bool,
  in_restore: bool,
  /// Native settlement ownership: never cleared by `Drop`.
  settlement_owned: bool,
  /// Set when the restore task's `JoinHandle` completed without releasing
  /// settlement ownership (panic/cancel), so a timed-out reconciliation can
  /// always be retried even after the handle has been consumed (`C1`).
  reconcile_pending: bool,
  active_operation: Option<Arc<RestoreOperation>>,
  /// The last operation that owned the gate, retained after ownership release
  /// so panic/cancel reconciliation can complete waiters if the task was
  /// interrupted between publishing its settlement and `operation.complete`
  /// (`M-A2`). Overwritten on the next `try_acquire`.
  last_operation: Option<Arc<RestoreOperation>>,
  active_worker: Option<Arc<DbWorker>>,
  swapping: bool,
  last_settlement: Option<RestoreSettlement>,
  /// Exact attempt identity `(operation_id, target_generation)` that produced
  /// `last_settlement` so `wake_completed_last_operation` never wakes a waiter
  /// with another attempt's settlement (`H2`, `R4`).
  last_settled_operation_id: Option<String>,
  last_settled_generation: Option<String>,
}

/// Operation identity and matching settlement captured under `GateState`
/// **before** releasing `handle_slot`, so a newer restore registering (or
/// settling) after slot release can never be selected or overwrite the earlier
/// operation's completion notification (`A-F1`, `G-A2`).
struct ReconcileTarget {
  operation: Option<Arc<RestoreOperation>>,
  worker: Option<Arc<DbWorker>>,
  settlement_owned: bool,
  last_operation: Option<Arc<RestoreOperation>>,
  last_settlement: Option<RestoreSettlement>,
}

fn capture_reconcile_target(state: &GateState) -> ReconcileTarget {
  let last_settlement = state.last_operation.as_ref().and_then(|op| {
    if state.last_settled_operation_id.as_deref() == Some(op.id())
      && state.last_settled_generation.as_deref() == Some(op.target_generation())
    {
      state.last_settlement.clone()
    } else {
      None
    }
  });
  ReconcileTarget {
    operation: state.active_operation.clone(),
    worker: state.active_worker.clone(),
    settlement_owned: state.settlement_owned,
    last_operation: state.last_operation.clone(),
    last_settlement,
  }
}

#[cfg(test)]
struct PostSlotReleaseBarrier {
  reached: tokio::sync::oneshot::Sender<()>,
  proceed: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
static POST_SLOT_RELEASE_BARRIER: std::sync::OnceLock<
  std::sync::Mutex<Option<PostSlotReleaseBarrier>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) fn install_post_slot_release_barrier() -> (
  tokio::sync::oneshot::Receiver<()>,
  tokio::sync::oneshot::Sender<()>,
) {
  let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
  let (proceed_tx, proceed_rx) = tokio::sync::oneshot::channel();
  let slot = POST_SLOT_RELEASE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  *slot.lock().expect("post-slot barrier lock") = Some(PostSlotReleaseBarrier {
    reached: reached_tx,
    proceed: proceed_rx,
  });
  (reached_rx, proceed_tx)
}

#[cfg(test)]
async fn await_post_slot_release_barrier() {
  let barrier = POST_SLOT_RELEASE_BARRIER
    .get_or_init(|| std::sync::Mutex::new(None))
    .lock()
    .expect("post-slot barrier lock")
    .take();
  if let Some(barrier) = barrier {
    let _ = barrier.reached.send(());
    let _ = barrier.proceed.await;
  }
}

struct GateInner {
  state: Mutex<GateState>,
  changed: Notify,
  handle_slot: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
  reconcile_lock: tokio::sync::Mutex<()>,
  phase_tx: watch::Sender<GatePhase>,
  blocking_active: watch::Sender<usize>,
}

#[derive(Clone)]
pub struct RestoreGate {
  inner: Arc<GateInner>,
}

pub struct RestoreGuard<'a> {
  gate: &'a RestoreGate,
  settlement_owner: bool,
}

pub struct SwapGuard<'a> {
  gate: &'a RestoreGate,
}

pub struct RestoreBlockingGuard {
  gate: RestoreGate,
}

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
          settlement_owned: false,
          reconcile_pending: false,
          active_operation: None,
          last_operation: None,
          active_worker: None,
          swapping: false,
          last_settlement: None,
          last_settled_operation_id: None,
          last_settled_generation: None,
        }),
        changed: Notify::new(),
        handle_slot: tokio::sync::Mutex::new(None),
        reconcile_lock: tokio::sync::Mutex::new(()),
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

  /// The ONLY `GatePhase` writer. Taking `&GateState` enforces that the caller
  /// holds the `GateState` lock at the moment `send_replace` executes.
  fn publish_locked(&self, _state: &GateState, phase: GatePhase) {
    self.inner.phase_tx.send_replace(phase);
  }

  /// Legacy permit acquisition (`perform.rs` and permit-level tests).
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
              return Ok(RestoreGuard {
                gate: self,
                settlement_owner: false,
              });
            }
            notified.as_mut().enable();
          }
          admission => return Err(RestoreRefused { admission }),
        }
      }
      notified.await;
    }
  }

  /// Native task's synchronous, non-blocking first action: claims admission
  /// and settlement ownership and publishes `Restoring` in one critical
  /// section.
  pub fn try_acquire(
    &self,
    worker: Arc<DbWorker>,
    operation: Arc<RestoreOperation>,
  ) -> Result<RestoreGuard<'_>, RestoreRefused> {
    let mut state = self.lock_state();
    if state.admission != RestoreAdmission::Running
      || state.in_restore
      || state.settlement_owned
      || state.active_operation.is_some()
    {
      return Err(RestoreRefused {
        admission: state.admission,
      });
    }
    state.in_restore = true;
    state.settlement_owned = true;
    state.reconcile_pending = false;
    state.active_worker = Some(worker);
    state.active_operation = Some(Arc::clone(&operation));
    state.last_operation = Some(operation);
    self.publish_locked(&state, GatePhase::Restoring);
    drop(state);
    self.inner.changed.notify_waiters();
    Ok(RestoreGuard {
      gate: self,
      settlement_owner: true,
    })
  }

  /// Exposes the handle-slot mutex so `routes.rs` can call `try_lock` directly.
  pub fn handle_slot(&self) -> &tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>> {
    &self.inner.handle_slot
  }

  /// Spawns and stores the restore task handle while holding BOTH the
  /// caller's `handle_slot` guard and `GateState` (lock order `slot -> state`).
  /// Because `try_acquire` locks `GateState`, `Restoring` cannot be observed
  /// while the slot is empty. Contains no `.await`.
  pub(crate) fn spawn_registered_restore(
    &self,
    slot: &mut Option<tokio::task::JoinHandle<()>>,
    spawn: impl FnOnce() -> tokio::task::JoinHandle<()>,
  ) -> Result<(), RestoreRefused> {
    let state = self.lock_state();
    if state.admission != RestoreAdmission::Running {
      return Err(RestoreRefused {
        admission: state.admission,
      });
    }
    if state.settlement_owned || slot.is_some() {
      return Err(RestoreRefused {
        admission: RestoreAdmission::Running,
      });
    }
    let handle = spawn();
    *slot = Some(handle);
    drop(state);
    Ok(())
  }

  /// Compatibility/test reservation via `try_lock`: never clears a live or
  /// unreconciled handle; clears only a finished handle once the gate's
  /// settlement ownership has already been released and phase is settled.
  pub fn try_reserve_handle_slot(
    &self,
  ) -> Result<tokio::sync::MutexGuard<'_, Option<tokio::task::JoinHandle<()>>>, RestoreStillRunning>
  {
    let mut guard = self
      .inner
      .handle_slot
      .try_lock()
      .map_err(|_| RestoreStillRunning {
        restore_in_progress: true,
      })?;
    if let Some(handle) = guard.as_ref() {
      let (settled_and_free, last_operation, last_settlement) = {
        let state = self.lock_state();
        let last_operation = state.last_operation.clone();
        let last_settlement = last_operation.as_ref().and_then(|op| {
          if state.last_settled_operation_id.as_deref() == Some(op.id())
            && state.last_settled_generation.as_deref() == Some(op.target_generation())
          {
            state.last_settlement.clone()
          } else {
            None
          }
        });
        (
          !state.settlement_owned && self.inner.phase_tx.borrow().is_settled(),
          last_operation,
          last_settlement,
        )
      };
      if !handle.is_finished() || !settled_and_free {
        return Err(RestoreStillRunning {
          restore_in_progress: true,
        });
      }
      self.wake_completed_last_operation(last_operation, last_settlement);
      *guard = None;
    }
    Ok(guard)
  }

  /// Bounded, cancellation-safe join of the restore task handle (`C1`).
  ///
  /// Polls `slot.as_mut()` **in place** while holding the async `handle_slot`
  /// mutex: cancelling this future drops only the guard, leaving `Some(handle)`
  /// intact in the slot (never detaching the task). Once the handle completes,
  /// it is cleared and abnormal/unreleased ownership is recorded via
  /// `reconcile_pending` so subsequent retries still reconcile even when the
  /// slot is empty.
  pub async fn join_restore_task(
    &self,
    budget: Duration,
  ) -> Result<bool, tokio::sync::TryLockError> {
    // Enforce one overall deadline across slot lock, handle join, and
    // reconciliation (`A-F4`).
    let deadline = Instant::now() + budget;
    let Ok(mut slot) = timeout_at(deadline, self.inner.handle_slot.lock()).await else {
      return Ok(false);
    };
    let (needs_reconcile, target) = if let Some(handle) = slot.as_mut() {
      match timeout_at(deadline, handle).await {
        Ok(join_res) => {
          *slot = None;
          let mut state = self.lock_state();
          let pending = join_res.is_err() || state.settlement_owned;
          if pending && state.settlement_owned {
            state.reconcile_pending = true;
          }
          // Capture exact operation identity AND matching settlement BEFORE
          // releasing `slot` (`A-F1`, `G-A2`).
          (pending, capture_reconcile_target(&state))
        }
        Err(_elapsed) => return Ok(false),
      }
    } else {
      let state = self.lock_state();
      let pending = state.reconcile_pending || state.settlement_owned;
      (pending, capture_reconcile_target(&state))
    };
    drop(slot);
    #[cfg(test)]
    await_post_slot_release_barrier().await;
    if needs_reconcile {
      let remaining = deadline.saturating_duration_since(Instant::now());
      Ok(self.reconcile_captured_restore(target, remaining).await)
    } else {
      self.wake_completed_last_operation(target.last_operation, target.last_settlement);
      Ok(true)
    }
  }

  /// Joins a finished handle **in place** (bounded) and reconciles it if the
  /// gate's settlement ownership was not cleanly released by the task (`C1`).
  /// Also retries pending reconciliation when a previous handle was already
  /// consumed and its first reconciliation timed out.
  pub(crate) async fn reconcile_panicked_handle_slot(&self, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    let Ok(mut slot) = self.inner.handle_slot.try_lock() else {
      return false;
    };
    let target = if let Some(handle) = slot.as_mut() {
      let slice_deadline = deadline.min(Instant::now() + RECONCILE_SLICE_BUDGET);
      match timeout_at(slice_deadline, handle).await {
        Ok(_res) => {
          // Handle output consumed: clear slot, mark pending if still owned,
          // and capture exact operation identity BEFORE releasing `slot` (`A-F1`).
          *slot = None;
          let mut state = self.lock_state();
          if state.settlement_owned {
            state.reconcile_pending = true;
          }
          Some(capture_reconcile_target(&state))
        }
        Err(_elapsed) => None,
      }
    } else {
      let state = self.lock_state();
      if state.reconcile_pending && state.settlement_owned {
        Some(capture_reconcile_target(&state))
      } else {
        None
      }
    };
    drop(slot);
    if let Some(target) = target {
      let remaining = deadline.saturating_duration_since(Instant::now());
      self.reconcile_captured_restore(target, remaining).await
    } else {
      false
    }
  }

  pub(crate) fn reconcile_mutex(&self) -> &tokio::sync::Mutex<()> {
    &self.inner.reconcile_lock
  }

  /// Wakes any waiter parked on `last_operation` when settlement ownership was
  /// already released (`!settlement_owned`), using the exact matching
  /// settlement captured before `handle_slot` was dropped (`M-A2`, `S-3`, `H2`, `R4`, `G-A2`).
  fn wake_completed_last_operation(
    &self,
    last_operation: Option<Arc<RestoreOperation>>,
    captured_settlement: Option<RestoreSettlement>,
  ) {
    if let Some(operation) = last_operation {
      if let Some(settlement) = operation.settlement().or(captured_settlement) {
        operation.complete(settlement);
      }
    }
  }

  async fn reconcile_captured_restore(&self, target: ReconcileTarget, budget: Duration) -> bool {
    if !target.settlement_owned {
      self.wake_completed_last_operation(target.last_operation, target.last_settlement);
      return true;
    }
    let Some(operation) = target.operation else {
      self.release_to_idle(None, None);
      return true;
    };
    if budget.is_zero() {
      return !self.is_settlement_owned_by(&operation);
    }
    let reconciled = timeout(
      budget,
      reconcile_interrupted_restore(self, &operation, target.worker.as_ref()),
    )
    .await;
    reconciled.is_ok() && !self.is_settlement_owned_by(&operation)
  }

  pub fn active_operation(&self) -> Option<Arc<RestoreOperation>> {
    self.lock_state().active_operation.clone()
  }

  pub(crate) fn is_settlement_owned_by(&self, operation: &Arc<RestoreOperation>) -> bool {
    let state = self.lock_state();
    state.settlement_owned
      && state
        .active_operation
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, operation))
  }

  #[cfg(test)]
  pub(crate) fn is_settlement_owned(&self) -> bool {
    self.lock_state().settlement_owned
  }

  /// Marks the active restore operation as needing retryable reconciliation
  /// while retaining `settlement_owned = true` (e.g. when database closure
  /// could not be confirmed during settlement, `R1`).
  pub(crate) fn mark_reconcile_pending(&self, operation: &Arc<RestoreOperation>) {
    let mut state = self.lock_state();
    let matches_active = state
      .active_operation
      .as_ref()
      .is_some_and(|active| Arc::ptr_eq(active, operation));
    if matches_active && state.settlement_owned {
      state.reconcile_pending = true;
    }
  }

  /// Clean pre-acceptance refusal by the task owning `operation`: releases
  /// settlement ownership and publishes `Idle { last }` while preserving prior
  /// `last` (refusal reasons are never stored in `last`).
  pub(crate) fn release_pre_acceptance(&self, operation: &Arc<RestoreOperation>) {
    {
      let mut state = self.lock_state();
      let matches_active = state
        .active_operation
        .as_ref()
        .is_some_and(|active| Arc::ptr_eq(active, operation));
      if !matches_active {
        return;
      }
      state.settlement_owned = false;
      state.reconcile_pending = false;
      state.in_restore = false;
      state.active_operation = None;
      state.active_worker = None;
      let last = state.last_settlement.clone();
      self.publish_locked(&state, GatePhase::Idle { last });
    }
    self.inner.changed.notify_waiters();
  }

  /// Whether a finished handle in the slot can be reaped synchronously by
  /// route registration. A panicked native task never clears `settlement_owned`
  /// (guard `Drop` does not), so its unreconciled handle is never reaped here.
  /// When reapable, also wakes any waiter still parked on `last_operation`
  /// from the `M-A2` post-release panic window (`S-3`).
  pub fn is_slot_handle_reapable(&self, handle: &tokio::task::JoinHandle<()>) -> bool {
    let (reapable, last_operation, last_settlement) = {
      let state = self.lock_state();
      let reapable = !state.settlement_owned
        && self.inner.phase_tx.borrow().is_settled()
        && handle.is_finished();
      let last_operation = if reapable {
        state.last_operation.clone()
      } else {
        None
      };
      let last_settlement = last_operation.as_ref().and_then(|op| {
        if state.last_settled_operation_id.as_deref() == Some(op.id())
          && state.last_settled_generation.as_deref() == Some(op.target_generation())
        {
          state.last_settlement.clone()
        } else {
          None
        }
      });
      (reapable, last_operation, last_settlement)
    };
    if reapable {
      self.wake_completed_last_operation(last_operation, last_settlement);
    }
    reapable
  }

  pub(crate) fn track_legacy_operation(&self, operation: Arc<RestoreOperation>) {
    let mut state = self.lock_state();
    state.active_operation = Some(operation);
  }

  pub(crate) fn clear_legacy_operation(&self, operation: &Arc<RestoreOperation>) {
    let mut state = self.lock_state();
    if state
      .active_operation
      .as_ref()
      .is_some_and(|active| Arc::ptr_eq(active, operation))
    {
      state.active_operation = None;
    }
  }

  pub fn admission(&self) -> RestoreAdmission {
    self.lock_state().admission
  }

  pub fn is_restore_in_progress(&self) -> bool {
    let state = self.lock_state();
    state.in_restore || state.settlement_owned
  }

  pub fn is_swapping(&self) -> bool {
    self.lock_state().swapping
  }

  /// Whether two `RestoreGate` handles refer to the same underlying gate.
  pub fn is_same_gate(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner, &other.inner)
  }

  pub fn phase(&self) -> GatePhase {
    self.inner.phase_tx.borrow().clone()
  }

  pub fn last_settlement(&self) -> Option<RestoreSettlement> {
    self.lock_state().last_settlement.clone()
  }

  pub fn phase_rx(&self) -> watch::Receiver<GatePhase> {
    self.inner.phase_tx.subscribe()
  }

  pub fn publish_restoring(&self) {
    let state = self.lock_state();
    self.publish_locked(&state, GatePhase::Restoring);
  }

  pub fn publish_settling(&self) {
    let state = self.lock_state();
    self.publish_locked(&state, GatePhase::Settling);
  }

  pub fn publish_settled(&self, settlement: RestoreSettlement) {
    let mut state = self.lock_state();
    state.last_settlement = Some(settlement.clone());
    self.publish_locked(&state, GatePhase::Settled { settlement });
  }

  fn publish_idle_locked(&self, state: &GateState) {
    let last = state.last_settlement.clone();
    self.publish_locked(state, GatePhase::Idle { last });
  }

  /// Publishes `Idle { last }` at ownership release (`L-A1`). Production
  /// completion calls this after `settle_and_release` publishes `Settled`.
  pub fn publish_idle(&self) {
    let state = self.lock_state();
    self.publish_idle_locked(&state);
  }

  pub fn publish_idle_with(&self, recorded: Option<RestoreSettlement>) {
    let mut state = self.lock_state();
    if let Some(recorded) = recorded {
      state.last_settlement = Some(recorded);
    }
    self.publish_idle_locked(&state);
  }

  /// Publishes `Settled { settlement }` AND releases settlement ownership in
  /// one `GateState` critical section. The caller then calls `publish_idle()`
  /// to transition to `Idle { last: Some(settlement) }` (`L-A1`); `last_settlement`
  /// is retained so the exit class reads the same value from either phase.
  pub fn settle_and_release(&self, settlement: RestoreSettlement) {
    let cached_snapshot = {
      let mut state = self.lock_state();
      state.last_settled_operation_id = state
        .active_operation
        .as_ref()
        .map(|op| op.id().to_string());
      state.last_settled_generation = state
        .active_operation
        .as_ref()
        .map(|op| op.target_generation().to_string());
      state.last_settlement = Some(settlement.clone());
      state.settlement_owned = false;
      state.reconcile_pending = false;
      state.in_restore = false;
      state.active_worker = None;
      let removed = state.active_operation.take();
      let cached_snapshot = removed
        .as_ref()
        .map(|op| op.snapshot_with_settlement(settlement.clone()));
      self.publish_locked(&state, GatePhase::Settled { settlement });
      cached_snapshot
    };
    if let Some(snapshot) = cached_snapshot {
      record_completed_status(snapshot);
    }
    self.publish_idle();
    self.inner.changed.notify_waiters();
  }

  /// Releases settlement ownership and publishes `Idle { last }` atomically
  /// under `GateState`. `new_last: None` preserves prior `last` (refusals and
  /// pre-acceptance cancel never pollute `last`).
  pub fn release_to_idle(
    &self,
    new_last: Option<RestoreSettlement>,
    operation: Option<&Arc<RestoreOperation>>,
  ) {
    let cached_snapshot = {
      let mut state = self.lock_state();
      // Revalidate ownership BEFORE clearing any gate state (`R2`).
      if let Some(target) = operation {
        let matches_active = state
          .active_operation
          .as_ref()
          .is_some_and(|active| Arc::ptr_eq(target, active));
        if !matches_active {
          return;
        }
      }
      let durable_settlement = new_last.clone();
      if let Some(last) = new_last {
        let settled_op = operation.or(state.active_operation.as_ref());
        let settled_op_id = settled_op.map(|op| op.id().to_string());
        let settled_op_gen = settled_op.map(|op| op.target_generation().to_string());
        state.last_settled_operation_id = settled_op_id;
        state.last_settled_generation = settled_op_gen;
        state.last_settlement = Some(last);
      }
      state.settlement_owned = false;
      state.reconcile_pending = false;
      state.in_restore = false;
      state.active_worker = None;
      let removed = state.active_operation.take();
      self.publish_idle_locked(&state);
      // Only cache durable settlements; unaccepted/duplicate attempts must
      // never enter `REGISTRY.completed` and shadow an existing record (`R4`).
      match (removed, durable_settlement) {
        (Some(op), Some(last)) => Some(op.snapshot_with_settlement(last)),
        _ => None,
      }
    };
    if let Some(snapshot) = cached_snapshot {
      record_completed_status(snapshot);
    }
    self.inner.changed.notify_waiters();
  }

  pub fn begin_swap(&self) -> SwapGuard<'_> {
    self.lock_state().swapping = true;
    SwapGuard { gate: self }
  }

  pub fn begin_blocking(&self) -> RestoreBlockingGuard {
    self
      .inner
      .blocking_active
      .send_modify(|count| *count = count.saturating_add(1));
    RestoreBlockingGuard { gate: self.clone() }
  }

  pub async fn wait_blocking_idle(&self) {
    let mut rx = self.inner.blocking_active.subscribe();
    loop {
      let idle = *rx.borrow_and_update() == 0;
      if idle {
        break;
      }
      if rx.changed().await.is_err() {
        break;
      }
    }
  }

  pub fn blocking_active(&self) -> usize {
    *self.inner.blocking_active.borrow()
  }

  fn barrier_ready(&self) -> bool {
    let state = self.lock_state();
    let phase_settled = self.inner.phase_tx.borrow().is_settled();
    !state.settlement_owned && phase_settled && !state.in_restore
  }

  /// Closes admission under a short sync lock and constructs the barrier
  /// **before the first `.await`**. Waits on `GatePhase::Settled | Idle` (never
  /// native `in_restore` permit drop) AND `wait_blocking_idle()`. Panicked or
  /// cancelled handles in the slot are joined and reconciled within budget;
  /// timeouts never count as settlement.
  pub async fn begin_shutdown(
    &self,
    wait: Duration,
  ) -> Result<ShutdownBarrier<'_>, RestoreStillRunning> {
    let deadline = Instant::now() + wait;
    let mut barrier = {
      let mut state = self.lock_state();
      let (owns_admission, committed) = match state.admission {
        RestoreAdmission::Running => {
          state.admission = RestoreAdmission::Stopped;
          state.closed_uncommitted = true;
          (true, false)
        }
        RestoreAdmission::Stopped => (false, !state.closed_uncommitted),
      };
      ShutdownBarrier {
        gate: self,
        owns_admission,
        committed,
      }
    };
    self.inner.changed.notify_waiters();

    let mut phase_rx = self.phase_rx();
    let mut blocking_rx = self.inner.blocking_active.subscribe();
    loop {
      if self.barrier_ready() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if timeout(
          remaining.max(Duration::from_millis(1)),
          self.wait_blocking_idle(),
        )
        .await
        .is_ok()
          && self.barrier_ready()
        {
          return Ok(barrier);
        }
      } else {
        let remaining = deadline.saturating_duration_since(Instant::now());
        self.reconcile_panicked_handle_slot(remaining).await;
        if self.barrier_ready() {
          continue;
        }
      }

      let now = Instant::now();
      if now >= deadline {
        if self.barrier_ready()
          && timeout(Duration::from_millis(5), self.wait_blocking_idle())
            .await
            .is_ok()
          && self.barrier_ready()
        {
          return Ok(barrier);
        }
        let reopen = {
          let mut state = self.lock_state();
          if barrier.owns_admission && state.closed_uncommitted {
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
        barrier.owns_admission = false;
        return Err(RestoreStillRunning {
          restore_in_progress: true,
        });
      }

      let notified = self.inner.changed.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      let tick = deadline
        .saturating_duration_since(Instant::now())
        .min(BARRIER_SLOT_CHECK_INTERVAL);
      tokio::select! {
        _ = phase_rx.changed() => {}
        _ = blocking_rx.changed() => {}
        _ = &mut notified => {}
        _ = tokio::time::sleep(tick) => {}
      }
    }
  }
}

impl ShutdownBarrier<'_> {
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
    if !self.settlement_owner {
      self.gate.lock_state().in_restore = false;
    }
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
      checkpoint_warning: None,
    })
  }

  fn settled_needs_recovery() -> RestoreSettlement {
    RestoreSettlement::NeedsRecovery {
      detail: "interrupted".to_string(),
    }
  }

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

  #[tokio::test]
  async fn a_blocking_guard_raises_the_count_before_spawn_and_lowers_it_on_drop() {
    let gate = RestoreGate::new();
    assert_eq!(gate.blocking_active(), 0);
    let guard = gate.begin_blocking();
    assert_eq!(gate.blocking_active(), 1);
    let body = tokio::task::spawn_blocking(move || {
      let _blocking = guard;
      1usize
    });
    let value = tokio::time::timeout(StdDuration::from_secs(10), body)
      .await
      .expect("the blocking body finished")
      .expect("the blocking body did not panic");
    assert_eq!(value, 1);
    assert_eq!(gate.blocking_active(), 0);
    tokio::time::timeout(StdDuration::from_secs(1), gate.wait_blocking_idle())
      .await
      .expect("an idle gate is idle at once");
  }

  /// A blocking task panic unwinds on its own blocking thread; its guard drops
  /// during unwind and the count returns to zero (it never aborts the process,
  /// since Cargo's release profile uses `panic = "unwind"`).
  #[tokio::test]
  async fn dropping_the_guard_releases_the_count_and_wakes_the_wait() {
    let gate = RestoreGate::new();
    let guard = gate.begin_blocking();
    let mut waiter = pin!(gate.wait_blocking_idle());
    poll_once_is_parked(&mut waiter, "a live guard");
    drop(guard);
    tokio::time::timeout(StdDuration::from_secs(10), waiter)
      .await
      .expect("the drop wakes the wait");
    assert_eq!(gate.blocking_active(), 0);
  }

  #[tokio::test]
  async fn wait_blocking_idle_observes_a_decrement_that_lands_before_the_wait() {
    let gate = RestoreGate::new();
    let guard = gate.begin_blocking();
    let mut waiter = pin!(gate.wait_blocking_idle());
    poll_once_is_parked(&mut waiter, "one live guard");
    drop(guard);
    tokio::time::timeout(StdDuration::from_secs(10), waiter)
      .await
      .expect("the decrement wakes the wait");
    assert_eq!(gate.blocking_active(), 0);
  }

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
    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
    while entered_rx.try_recv().is_err() {
      assert!(tokio::time::Instant::now() < deadline);
      tokio::task::yield_now().await;
    }
    assert_eq!(gate.blocking_active(), 1);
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
    assert!(
      gate
        .try_reserve_handle_slot()
        .expect_err("a live handle occupies the slot")
        .restore_in_progress
    );
    assert!(gate
      .join_restore_task(StdDuration::from_secs(2))
      .await
      .unwrap());
    let slot = gate
      .try_reserve_handle_slot()
      .expect("a finished and joined slot is free for registration");
    assert!(slot.is_none());
  }

  #[tokio::test]
  async fn a_held_reservation_blocks_the_next_one_until_it_is_dropped() {
    let gate = RestoreGate::new();
    let held = gate
      .try_reserve_handle_slot()
      .expect("the first reservation succeeds");
    tokio::task::yield_now().await;
    assert!(
      gate
        .try_reserve_handle_slot()
        .expect_err("the held reservation still occupies the slot")
        .restore_in_progress
    );
    drop(held);
    assert!(gate.try_reserve_handle_slot().is_ok());
  }

  #[tokio::test]
  async fn idle_publishing_preserves_the_last_settlement() {
    let gate = RestoreGate::new();
    let mut rx = gate.phase_rx();
    gate.publish_settled(settled_ok());
    assert!(matches!(gate.phase(), GatePhase::Settled { .. }));
    gate.publish_idle();
    match gate.phase() {
      GatePhase::Idle { last } => {
        assert!(matches!(
          last,
          Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
        ));
      }
      other => panic!("expected Idle, got {other:?}"),
    }
    // Production completion (`settle_and_release`) transitions to `Idle { last }` (`L-A1`).
    gate.settle_and_release(settled_ok());
    assert!(matches!(
      gate.phase(),
      GatePhase::Idle {
        last: Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
      }
    ));
    gate.publish_idle_with(Some(settled_needs_recovery()));
    let phase = rx.borrow_and_update().clone();
    match phase {
      GatePhase::Idle { last } => {
        assert!(matches!(
          last,
          Some(RestoreSettlement::NeedsRecovery { .. })
        ));
      }
      other => panic!("expected Idle, got {other:?}"),
    }
  }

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
    assert_eq!(gate.admission(), RestoreAdmission::Running);

    let mut barrier = gate
      .begin_shutdown(StdDuration::from_secs(1))
      .await
      .expect("admission closes again");
    barrier.commit();
    drop(barrier);
    assert_eq!(gate.admission(), RestoreAdmission::Stopped);
  }
}
