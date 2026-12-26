use super::super::operation::{record_completed_status, RestoreOperation, RestoreSettlement};
use super::types::{
  capture_reconcile_target, GatePhase, GateState, RestoreAdmission, RestoreBlockingGuard,
  RestoreGate, RestoreObserveResult, RestoreStillRunning, ShutdownBarrier, SwapGuard,
};
use crate::core::shutdown_intent::ShutdownIntent;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{timeout, Instant};

/// Cadence for waking a barrier loop to inspect the handle slot (watch and
/// `Notify` changes wake immediately; this only bounds handle-slot discovery).
const BARRIER_SLOT_CHECK_INTERVAL: Duration = Duration::from_millis(25);
/// Bounded slice for joining a finished handle in one barrier pass.
pub(super) const RECONCILE_SLICE_BUDGET: Duration = Duration::from_secs(2);

impl RestoreGate {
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

  /// Returns the operation ID of the currently active restore, if any.
  pub fn active_operation_id(&self) -> Option<String> {
    self
      .lock_state()
      .active_operation
      .as_ref()
      .map(|op| op.id().to_string())
  }

  /// Integration-test-only helper: resets the process-wide gate singleton
  /// between serialized tests in `tests/backup_restore/`. Never call from
  /// production code.
  #[doc(hidden)]
  pub fn reset_for_tests(&self) {
    if let Ok(mut slot) = self.inner.handle_slot.try_lock() {
      *slot = None;
    }
    let mut state = self.lock_state();
    state.admission = RestoreAdmission::Running;
    state.closed_uncommitted = false;
    state.in_restore = false;
    state.settlement_owned = false;
    state.reconcile_pending = false;
    state.active_operation = None;
    state.last_operation = None;
    state.active_worker = None;
    state.swapping = false;
    state.last_settlement = None;
    state.settlement_seq = 0;
    state.last_settled_operation_id = None;
    state.last_settled_generation = None;
    state.coordinator_attached = false;
    state.coordinator_observed_handle = false;
    state.coordinator_shutdown_intent = None;
    state.active_shutdown_intent = None;
    self.publish_locked(&state, GatePhase::Idle { last: None });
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

  /// Monotonic sequence number incremented each time a durable settlement is
  /// recorded on this gate.
  pub fn settlement_seq(&self) -> u64 {
    self.lock_state().settlement_seq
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
    state.settlement_seq = state.settlement_seq.saturating_add(1);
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
      state.settlement_seq = state.settlement_seq.saturating_add(1);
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
      state.settlement_seq = state.settlement_seq.saturating_add(1);
      state.settlement_owned = false;
      state.reconcile_pending = false;
      state.in_restore = false;
      state.active_worker = None;
      state.active_shutdown_intent = None;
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
        state.settlement_seq = state.settlement_seq.saturating_add(1);
      }
      state.settlement_owned = false;
      state.reconcile_pending = false;
      state.in_restore = false;
      state.active_worker = None;
      state.active_shutdown_intent = None;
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

  /// Marks this gate as owned by a persistent shutdown coordinator (`H-01`).
  pub fn attach_coordinator(&self) {
    self.lock_state().coordinator_attached = true;
  }

  /// Attaches the persistent shutdown coordinator and its shared
  /// `ShutdownIntent` so coordinator-driven reconciliation always requests
  /// shutdown before releasing restore ownership.
  pub fn attach_coordinator_intent(&self, intent: Arc<ShutdownIntent>) {
    let mut state = self.lock_state();
    state.coordinator_attached = true;
    state.coordinator_shutdown_intent = Some(intent);
  }

  /// Marks the most recently completed restore handle as observed by the
  /// persistent coordinator after its post-settlement decision has been applied.
  pub fn mark_restore_observed(&self) {
    self.lock_state().coordinator_observed_handle = true;
    self.inner.changed.notify_waiters();
  }

  /// Cancel-safe continuous wait on the registered restore task handle for the
  /// persistent coordinator (`H-01`). If no handle is registered, returns
  /// `NoHandle` immediately. If `cancel` resolves first, drops the slot lock
  /// without removing or aborting the handle.
  pub async fn await_registered_restore_or_cancel(
    &self,
    cancel: impl std::future::Future<Output = ()>,
    reconcile_budget: Duration,
  ) -> RestoreObserveResult {
    let mut slot = self.inner.handle_slot.lock().await;
    let Some(handle) = slot.as_mut() else {
      return RestoreObserveResult::NoHandle;
    };
    let join_res = tokio::select! {
      biased;
      _ = cancel => return RestoreObserveResult::Cancelled,
      res = handle => res,
    };
    *slot = None;
    let (needs_reconcile, target) = {
      let mut state = self.lock_state();
      let pending = join_res.is_err() || state.settlement_owned;
      if pending && state.settlement_owned {
        state.reconcile_pending = true;
      }
      (pending, capture_reconcile_target(&state))
    };
    drop(slot);
    if needs_reconcile {
      let _ = self
        .reconcile_captured_restore(target, reconcile_budget)
        .await;
    } else {
      self.wake_completed_last_operation(target.last_operation, target.last_settlement);
    }
    RestoreObserveResult::Completed
  }
}
