use super::super::operation::{
  reconcile_interrupted_restore_with_shutdown, RestoreOperation, RestoreSettlement,
};
use super::shutdown::RECONCILE_SLICE_BUDGET;
use super::types::{
  capture_reconcile_target, GateInner, GatePhase, GateState, ReconcileTarget, RestoreAdmission,
  RestoreGate, RestoreGuard, RestoreRefused, RestoreStillRunning,
};
use crate::core::db::DbWorker;
use crate::core::shutdown_intent::ShutdownIntent;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{watch, Notify};
use tokio::time::{timeout, timeout_at, Instant};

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
          settlement_seq: 0,
          last_settled_operation_id: None,
          last_settled_generation: None,
          coordinator_attached: false,
          coordinator_observed_handle: true,
          coordinator_shutdown_intent: None,
          active_shutdown_intent: None,
        }),
        changed: Notify::new(),
        handle_slot: tokio::sync::Mutex::new(None),
        reconcile_lock: tokio::sync::Mutex::new(()),
        phase_tx,
        blocking_active: blocking_tx,
      }),
    }
  }

  pub(super) fn lock_state(&self) -> MutexGuard<'_, GateState> {
    self
      .inner
      .state
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
  }

  /// The ONLY `GatePhase` writer. Taking `&GateState` enforces that the caller
  /// holds the `GateState` lock at the moment `send_replace` executes.
  pub(super) fn publish_locked(&self, _state: &GateState, phase: GatePhase) {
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
    self.try_acquire_inner(worker, operation, None)
  }

  /// Production acquisition binding the shared `ShutdownIntent` so every
  /// abnormal reconciliation path requests shutdown before ownership release.
  pub fn try_acquire_with_shutdown(
    &self,
    worker: Arc<DbWorker>,
    operation: Arc<RestoreOperation>,
    shutdown_intent: Arc<ShutdownIntent>,
  ) -> Result<RestoreGuard<'_>, RestoreRefused> {
    self.try_acquire_inner(worker, operation, Some(shutdown_intent))
  }

  fn try_acquire_inner(
    &self,
    worker: Arc<DbWorker>,
    operation: Arc<RestoreOperation>,
    shutdown_intent: Option<Arc<ShutdownIntent>>,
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
    state.active_shutdown_intent = shutdown_intent;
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

  /// Synchronously closes restore admission (`Running -> Stopped`) under
  /// `GateState` only (never touches `handle_slot`), for `ShutdownIntent`'s
  /// `AdmissionCloser` hook (`GC-H4`, `R10-H3`).
  pub fn close_admission(&self) {
    {
      let mut state = self.lock_state();
      state.admission = RestoreAdmission::Stopped;
      state.closed_uncommitted = false;
    }
    self.inner.changed.notify_waiters();
  }

  /// Exposes the gate's change notifier so the persistent shutdown coordinator
  /// wakes immediately when a restore handle is registered or state changes.
  pub fn changed_notify(&self) -> &Notify {
    &self.inner.changed
  }

  /// True when a restore holds unresolved ownership or pending reconciliation.
  pub fn has_unresolved_restore(&self) -> bool {
    let state = self.lock_state();
    state.in_restore || state.settlement_owned || state.reconcile_pending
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
    let mut state = self.lock_state();
    if state.admission != RestoreAdmission::Running {
      return Err(RestoreRefused {
        admission: state.admission,
      });
    }
    if state.settlement_owned
      || slot.is_some()
      || (state.coordinator_attached && !state.coordinator_observed_handle)
    {
      return Err(RestoreRefused {
        admission: RestoreAdmission::Running,
      });
    }
    let handle = spawn();
    *slot = Some(handle);
    state.coordinator_observed_handle = false;
    drop(state);
    self.inner.changed.notify_waiters();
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
          !state.settlement_owned
            && (!state.coordinator_attached || state.coordinator_observed_handle)
            && self.inner.phase_tx.borrow().is_settled(),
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
  pub(super) fn wake_completed_last_operation(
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

  pub(super) async fn reconcile_captured_restore(
    &self,
    target: ReconcileTarget,
    budget: Duration,
  ) -> bool {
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
      reconcile_interrupted_restore_with_shutdown(
        self,
        &operation,
        target.worker.as_ref(),
        target.shutdown_intent.as_ref(),
      ),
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
      state.active_shutdown_intent = None;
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
        && (!state.coordinator_attached || state.coordinator_observed_handle)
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
}
