use super::super::operation::{RestoreOperation, RestoreSettlement};
use crate::core::db::DbWorker;
use crate::core::shutdown_intent::ShutdownIntent;
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Notify};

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

pub(super) struct GateState {
  pub(super) admission: RestoreAdmission,
  pub(super) closed_uncommitted: bool,
  pub(super) in_restore: bool,
  /// Native settlement ownership: never cleared by `Drop`.
  pub(super) settlement_owned: bool,
  /// Set when the restore task's `JoinHandle` completed without releasing
  /// settlement ownership (panic/cancel), so a timed-out reconciliation can
  /// always be retried even after the handle has been consumed (`C1`).
  pub(super) reconcile_pending: bool,
  pub(super) active_operation: Option<Arc<RestoreOperation>>,
  /// The last operation that owned the gate, retained after ownership release
  /// so panic/cancel reconciliation can complete waiters if the task was
  /// interrupted between publishing its settlement and `operation.complete`
  /// (`M-A2`). Overwritten on the next `try_acquire`.
  pub(super) last_operation: Option<Arc<RestoreOperation>>,
  pub(super) active_worker: Option<Arc<DbWorker>>,
  pub(super) swapping: bool,
  pub(super) last_settlement: Option<RestoreSettlement>,
  /// Monotonic counter incremented every time a durable `last_settlement` is
  /// recorded so observers distinguish a new settlement from an identical
  /// prior value (`GC-C2`).
  pub(super) settlement_seq: u64,
  /// Exact attempt identity `(operation_id, target_generation)` that produced
  /// `last_settlement` so `wake_completed_last_operation` never wakes a waiter
  /// with another attempt's settlement (`H2`, `R4`).
  pub(super) last_settled_operation_id: Option<String>,
  pub(super) last_settled_generation: Option<String>,
  /// True once a persistent shutdown coordinator has attached as the
  /// authoritative consumer of registered restore task completions (`H-01`).
  pub(super) coordinator_attached: bool,
  /// False from `spawn_registered_restore` until the attached coordinator has
  /// joined/reconciled the handle and applied its post-settlement decision
  /// (`H-01`), preventing concurrent routes from removing an unobserved handle.
  pub(super) coordinator_observed_handle: bool,
  /// Shared shutdown intent attached by the lifecycle coordinator so every
  /// coordinator-driven reconciliation requests shutdown before release.
  pub(super) coordinator_shutdown_intent: Option<Arc<ShutdownIntent>>,
  /// Shared shutdown intent bound to the currently active restore attempt.
  pub(super) active_shutdown_intent: Option<Arc<ShutdownIntent>>,
}

/// Outcome of the persistent coordinator's cancel-safe restore handle wait
/// (`H-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreObserveResult {
  NoHandle,
  Cancelled,
  Completed,
}

/// Operation identity and matching settlement captured under `GateState`
/// **before** releasing `handle_slot`, so a newer restore registering (or
/// settling) after slot release can never be selected or overwrite the earlier
/// operation's completion notification (`A-F1`, `G-A2`).
pub(super) struct ReconcileTarget {
  pub(super) operation: Option<Arc<RestoreOperation>>,
  pub(super) worker: Option<Arc<DbWorker>>,
  pub(super) shutdown_intent: Option<Arc<ShutdownIntent>>,
  pub(super) settlement_owned: bool,
  pub(super) last_operation: Option<Arc<RestoreOperation>>,
  pub(super) last_settlement: Option<RestoreSettlement>,
}

pub(super) fn capture_reconcile_target(state: &GateState) -> ReconcileTarget {
  let last_settlement = state.last_operation.as_ref().and_then(|op| {
    if state.last_settled_operation_id.as_deref() == Some(op.id())
      && state.last_settled_generation.as_deref() == Some(op.target_generation())
    {
      state.last_settlement.clone()
    } else {
      None
    }
  });
  let shutdown_intent = state
    .active_shutdown_intent
    .clone()
    .or_else(|| state.coordinator_shutdown_intent.clone());
  ReconcileTarget {
    operation: state.active_operation.clone(),
    worker: state.active_worker.clone(),
    shutdown_intent,
    settlement_owned: state.settlement_owned,
    last_operation: state.last_operation.clone(),
    last_settlement,
  }
}

pub(super) struct GateInner {
  pub(super) state: Mutex<GateState>,
  pub(super) changed: Notify,
  pub(super) handle_slot: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
  pub(super) reconcile_lock: tokio::sync::Mutex<()>,
  pub(super) phase_tx: watch::Sender<GatePhase>,
  pub(super) blocking_active: watch::Sender<usize>,
}

#[derive(Clone)]
pub struct RestoreGate {
  pub(super) inner: Arc<GateInner>,
}

pub struct RestoreGuard<'a> {
  pub(super) gate: &'a RestoreGate,
  pub(super) settlement_owner: bool,
}

pub struct SwapGuard<'a> {
  pub(super) gate: &'a RestoreGate,
}

pub struct RestoreBlockingGuard {
  pub(super) gate: RestoreGate,
}

pub struct ShutdownBarrier<'a> {
  pub(super) gate: &'a RestoreGate,
  pub(super) owns_admission: bool,
  pub(super) committed: bool,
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
