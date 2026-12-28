//! Full restore-task lifetime observation and post-settlement decision table
//! (`GC-C2`, `R10-H5`).
//!
//! The persistent shutdown coordinator observes the registered restore-task
//! `JoinHandle` across its entire lifetime (not only while `GatePhase::Restoring`)
//! and applies the 5-row post-settlement decision table without ever cancelling
//! or overriding an already-requested `Quit`/`Restart` intent.

use super::super::types::LifecycleInner;
use crate::core::shutdown_intent::{LifecycleCause, ShutdownAction};
use crate::features::backup::restore_service::{RestoreOutcome, RestoreSettlement};
use std::time::Duration;

/// Bounded slice for joining/reconciling a completed restore task while the
/// coordinator is in its idle observation loop.
const OBSERVE_JOIN_SLICE: Duration = Duration::from_millis(250);

/// Authoritatively observes either an active registered restore task's
/// `JoinHandle` (awaited continuously in `tokio::select!`) or an idle wait for
/// shutdown intent / new restore registration (`GC-C2`, `H-01`).
///
/// Eliminates the missed-completion race because `restore_notified` is
/// registered before checking the handle slot, and once a handle exists the
/// coordinator awaits it directly in place (cancel-safe on shutdown intent).
pub(super) async fn await_or_observe_restore(
  inner: &LifecycleInner,
  seen_seq: u64,
  phase_rx: &mut tokio::sync::watch::Receiver<crate::features::backup::GatePhase>,
  observed_settlement_seq: &mut u64,
) {
  // Register restore notification BEFORE inspecting slot/unresolved state so a
  // concurrent registration cannot race between check and await (`H-01`).
  let restore_notified = inner.restore_gate.changed_notify().notified();
  tokio::pin!(restore_notified);
  restore_notified.as_mut().enable();

  let completed = if inner.restore_gate.has_unresolved_restore() {
    matches!(
      inner
        .restore_gate
        .join_restore_task_with_shutdown(OBSERVE_JOIN_SLICE, Some(&inner.intent))
        .await,
      Ok(true)
    )
  } else {
    let cancel = async {
      let _ = inner.intent.wait_for_change(seen_seq).await;
    };
    match inner
      .restore_gate
      .await_registered_restore_or_cancel(cancel, OBSERVE_JOIN_SLICE, Some(&inner.intent))
      .await
    {
      crate::features::backup::RestoreObserveResult::Completed => true,
      crate::features::backup::RestoreObserveResult::Cancelled => return,
      crate::features::backup::RestoreObserveResult::NoHandle => {
        // Also catch any settlement recorded without a registered handle
        // (e.g., direct test/legacy path).
        if inner.restore_gate.settlement_seq() != *observed_settlement_seq {
          true
        } else {
          let intent_wait = inner.intent.wait_for_change(seen_seq);
          tokio::select! {
            _ = intent_wait => {}
            _ = phase_rx.changed() => {}
            _ = &mut restore_notified => {}
          }
          return;
        }
      }
    }
  };

  if !completed {
    return;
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
    inner
      .intent
      .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
    inner.restore_gate.mark_restore_observed();
    return;
  }

  let current_seq = inner.restore_gate.settlement_seq();
  let settlement_unchanged = *observed_settlement_seq == current_seq;
  *observed_settlement_seq = current_seq;
  let current_settlement = inner
    .restore_gate
    .phase()
    .last_settlement()
    .cloned()
    .or_else(|| inner.restore_gate.last_settlement());
  apply_post_settlement_decision(inner, settlement_unchanged, current_settlement.as_ref());
  inner.restore_gate.mark_restore_observed();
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
      inner
        .intent
        .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
    }
    return;
  }
  match current_settlement {
    // Row 1: no durable settlement recorded
    None => {
      if !worker_healthy {
        inner
          .intent
          .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
      }
    }
    // Row 2: Succeeded -> controlled StopServer
    Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. })) => {
      inner
        .intent
        .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
    }
    // Row 3 & Row 4: Failed -> continue serving iff worker is healthy, else StopServer
    Some(RestoreSettlement::Finished(RestoreOutcome::Err(_))) => {
      if !worker_healthy {
        inner
          .intent
          .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
      }
    }
    // Row 5: NeedsRecovery -> controlled Recoverable shutdown
    Some(RestoreSettlement::NeedsRecovery { .. }) => {
      inner
        .intent
        .request_with_cause(ShutdownAction::StopServer, LifecycleCause::Restore);
    }
  }
}
