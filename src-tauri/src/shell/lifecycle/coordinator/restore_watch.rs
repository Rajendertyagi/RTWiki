//! Full restore-task lifetime observation and post-settlement decision table
//! (`GC-C2`, `R10-H5`).
//!
//! The persistent shutdown coordinator observes the registered restore-task
//! `JoinHandle` across its entire lifetime (not only while `GatePhase::Restoring`)
//! and applies the 5-row post-settlement decision table without ever cancelling
//! or overriding an already-requested `Quit`/`Restart` intent.

use super::super::types::LifecycleInner;
use crate::core::shutdown_intent::ShutdownAction;
use crate::features::backup::restore_service::{RestoreOutcome, RestoreSettlement};
use std::time::Duration;

/// Bounded slice for joining/reconciling a completed restore task while the
/// coordinator is in its idle observation loop.
const OBSERVE_JOIN_SLICE: Duration = Duration::from_millis(250);

/// Checks whether the restore gate currently holds a registered task handle or
/// unresolved restore ownership, and if a handle has completed (or reconcile is
/// pending), joins/reconciles it and applies the `GC-C2` 5-row post-settlement
/// decision table.
///
/// Returns `true` if a restore completion or reconciliation was processed.
pub(super) async fn observe_restore_lifetime_step(inner: &LifecycleInner) -> bool {
  // Fast non-blocking check: only lock `handle_slot` if a handle is present
  // and finished, or if unresolved reconciliation is pending.
  let should_join = {
    if inner.restore_gate.has_unresolved_restore() {
      true
    } else if let Ok(slot) = inner.restore_gate.handle_slot().try_lock() {
      slot.as_ref().is_some_and(|handle| handle.is_finished())
    } else {
      false
    }
  };
  if !should_join {
    return false;
  }

  // Snapshot prior settlement sequence before joining so we can distinguish
  // "never durably accepted" from a new durable settlement even if two
  // consecutive settlements carry identical values (`GC-C2` row 1).
  let prev_seq = inner.restore_gate.settlement_seq();

  // `join_restore_task` awaits handle completion (bounded), waits for
  // `wait_blocking_idle()`, and reconciles any abnormal panic/cancellation.
  match inner
    .restore_gate
    .join_restore_task(OBSERVE_JOIN_SLICE)
    .await
  {
    Ok(true) => {}
    Ok(false) | Err(_) => return false,
  }

  // Ensure any blocking restore work has finished before classifying the
  // post-settlement state (`GC-C2`). Bound the wait so a stuck blocking owner
  // never wedges the idle observation loop; on timeout, request `StopServer`
  // so the coordinator transitions to `Pending(RestoreSettling)`.
  if tokio::time::timeout(OBSERVE_JOIN_SLICE, inner.restore_gate.wait_blocking_idle())
    .await
    .is_err()
    || inner.restore_gate.has_unresolved_restore()
  {
    inner.intent.request(ShutdownAction::StopServer);
    return true;
  }

  let current_seq = inner.restore_gate.settlement_seq();
  let current_settlement = inner
    .restore_gate
    .phase()
    .last_settlement()
    .cloned()
    .or_else(|| inner.restore_gate.last_settlement());
  apply_post_settlement_decision(inner, prev_seq == current_seq, current_settlement.as_ref());
  true
}

/// Applies the `GC-C2` 5-row post-settlement decision table.
///
/// Selects ONLY the restore-driven backend action and **never** cancels or
/// overrides an already-requested `Quit`/`Restart` intent (`ShutdownIntent` is
/// strictly monotonic: `StopServer < Quit < Restart`):
/// 1. Never durably accepted (settlement sequence unchanged & worker healthy)
///    -> keep serving (any pending `Quit`/`Restart` proceeds untouched).
/// 2. `Succeeded` (`Ok { .. }`) -> request `StopServer`.
/// 3. `Failed` (`Err(_)`) with healthy serving worker -> keep serving (any
///    pending `Quit`/`Restart` proceeds untouched).
/// 4. `Failed` (`Err(_)`) with fenced/closed worker -> request `StopServer`.
/// 5. `NeedsRecovery` or uncertain -> request `StopServer` (exit class will be
///    `Recoverable`).
fn apply_post_settlement_decision(
  inner: &LifecycleInner,
  settlement_unchanged: bool,
  current_settlement: Option<&RestoreSettlement>,
) {
  let worker_healthy = !inner.worker.is_shutdown() && !inner.worker.is_fenced_open();
  if settlement_unchanged {
    if !worker_healthy {
      inner.intent.request(ShutdownAction::StopServer);
    }
    return;
  }
  match current_settlement {
    // Row 1: no durable settlement recorded
    None => {
      if !worker_healthy {
        inner.intent.request(ShutdownAction::StopServer);
      }
    }
    // Row 2: Succeeded -> controlled StopServer
    Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. })) => {
      inner.intent.request(ShutdownAction::StopServer);
    }
    // Row 3 & Row 4: Failed -> continue serving iff worker is healthy, else StopServer
    Some(RestoreSettlement::Finished(RestoreOutcome::Err(_))) => {
      if !worker_healthy {
        inner.intent.request(ShutdownAction::StopServer);
      }
    }
    // Row 5: NeedsRecovery -> controlled Recoverable shutdown
    Some(RestoreSettlement::NeedsRecovery { .. }) => {
      inner.intent.request(ShutdownAction::StopServer);
    }
  }
}
