//! Persistent headless shutdown coordinator (`C3`, `GC-C1`, `GC-C2`, `GC-H3`,
//! `GC-H4`, `GC-H6`).
//!
//! Spawns one persistent Tokio task per [`Lifecycle`] holding an `Arc` clone
//! of `LifecycleInner` so it outlives any caller future. Publishes
//! [`ShutdownState`] over one `watch` channel and observes both
//! [`ShutdownIntent`] upgrades and the full registered restore-task lifetime.

mod restore_watch;
mod runner;
#[cfg(test)]
mod tests;

use super::super::markers;
use super::start::step;
use super::types::{
  Lifecycle, LifecycleInner, PendingReason, ShutdownExitClass, ShutdownOutcome, ShutdownState,
  ShutdownWait,
};
use crate::core::config::{SHUTDOWN_DRAIN_TIMEOUT_MS, SHUTDOWN_FULL_SAVE_TIMEOUT_MS};
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// RAII guard ensuring that if the persistent coordinator task ever panics or
/// unwinds before publishing a terminal `Finished` outcome, waiters wake
/// immediately with a `Recoverable` outcome rather than hanging forever.
struct CoordinatorPanicGuard {
  inner: Arc<LifecycleInner>,
  completed_normally: bool,
}

impl Drop for CoordinatorPanicGuard {
  fn drop(&mut self) {
    self.inner.coordinator_alive.store(false, Ordering::SeqCst);
    if self.completed_normally {
      return;
    }
    self.inner.logger.error(
      "Shutdown coordinator exited unexpectedly",
      &[("event", json!("shutdown_coordinator_panic"))],
    );
    self.inner.logger.flush();
    let snap = self.inner.intent.snapshot();
    let outcome = ShutdownOutcome {
      action: snap.action.unwrap_or(ShutdownAction::StopServer),
      exit_class: ShutdownExitClass::Recoverable,
      handled_sequence: snap.sequence,
      full_save_ok: None,
      detail: Some("shutdown coordinator exited unexpectedly".to_string()),
    };
    self
      .inner
      .state_tx
      .send_replace(ShutdownState::Finished(outcome));
  }
}

/// Spawns the single persistent coordinator task for `inner`.
pub(super) fn spawn_coordinator(inner: Arc<LifecycleInner>) {
  tokio::spawn(async move {
    run_coordinator(inner).await;
  });
}

async fn run_coordinator(inner: Arc<LifecycleInner>) {
  let mut guard = CoordinatorPanicGuard {
    inner: Arc::clone(&inner),
    completed_normally: false,
  };
  let mut phase_rx = inner.restore_gate.phase_rx();

  // Idle / Running loop: wait for either a shutdown intent or a registered
  // restore task completion (`GC-C2`).
  loop {
    let snap = inner.intent.snapshot();
    if snap.action.is_some() {
      break;
    }
    let seen_seq = snap.sequence;

    if restore_watch::observe_restore_lifetime_step(&inner).await {
      continue;
    }

    let intent_wait = inner.intent.wait_for_change(seen_seq);
    let restore_notified = inner.restore_gate.changed_notify().notified();
    tokio::pin!(restore_notified);
    restore_notified.as_mut().enable();

    tokio::select! {
      _ = intent_wait => {}
      _ = phase_rx.changed() => {}
      _ = &mut restore_notified => {}
    }
  }

  runner::execute_shutdown_sequence(&inner).await;
  guard.completed_normally = true;
}

impl Lifecycle {
  /// Creates the clean-exit marker after the HTTP listener is bound and
  /// healthy (`bootstrap.ts:635-639`). Serialized under
  /// `marker_owned_by_shutdown` against shutdown intent and marker cleanup
  /// (`GC-H4`); a no-op once shutdown has been requested or claimed ownership.
  pub fn mark_listener_ready(&self) -> bool {
    let created = {
      let owned = self
        .inner
        .marker_owned_by_shutdown
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
      if *owned || self.inner.stopped.load(Ordering::SeqCst) || self.inner.intent.is_requested() {
        return false;
      }
      markers::create_clean_exit_marker(&self.inner.data_dir)
    };
    step(
      &self.inner.logger,
      "server_healthy",
      &[("port", json!(self.inner.port))],
    );
    created
  }

  /// Publishes `Pending(StartupSettling)` when backend startup fails after
  /// `Lifecycle::start` and is draining owned resources (`GC-C1`).
  pub fn enter_startup_settling(&self) {
    self.inner.state_tx.send_if_modified(|state| {
      if matches!(state, ShutdownState::Finished(_)) {
        false
      } else {
        *state = ShutdownState::Pending(PendingReason::StartupSettling);
        true
      }
    });
  }

  /// Whether the backup schedule is still held (stopped at shutdown).
  pub fn schedule_is_running(&self) -> bool {
    self
      .inner
      .schedule
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false)
  }

  /// The default caller wait deadline: drain bound plus full-save bound.
  pub fn default_shutdown_deadline() -> Duration {
    Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS + SHUTDOWN_FULL_SAVE_TIMEOUT_MS)
  }

  /// Shared upgrade-only shutdown intent.
  pub fn shutdown_intent(&self) -> Arc<ShutdownIntent> {
    Arc::clone(&self.inner.intent)
  }

  /// Current published coordinator state.
  pub fn state(&self) -> ShutdownState {
    self.inner.state_tx.borrow().clone()
  }

  /// Subscribes to the single `ShutdownState` watch channel.
  pub fn subscribe_state(&self) -> watch::Receiver<ShutdownState> {
    self.inner.state_tx.subscribe()
  }

  /// Deterministic single source for whether this lifecycle still holds
  /// unsettled owned resources (`DbWorker`, backup schedule, listener, parser
  /// pool). Returns `false` once `Finished(_)` (including `Finished(StopServer)`,
  /// where only the logger remains open).
  pub fn has_owned_work(&self) -> bool {
    !matches!(self.state(), ShutdownState::Finished(_))
  }

  /// Requests `action` on the shared [`ShutdownIntent`] and waits up to
  /// `deadline` for a sequence-matched `Finished` outcome (`GC-H3`).
  ///
  /// Returning [`ShutdownWait::TimedOut`] never cancels the persistent
  /// coordinator and never reopens admission.
  pub async fn request_shutdown(&self, action: ShutdownAction, deadline: Duration) -> ShutdownWait {
    let snap = self.inner.intent.request(action);
    self
      .wait_for_finished(action, snap.sequence, deadline)
      .await
  }

  /// Sequence-matched, cancel-safe wait for `ShutdownState::Finished` where
  /// `outcome.action >= min_action && outcome.handled_sequence >= min_sequence`
  /// (`GC-H3`). If the coordinator task has exited abnormally (even without
  /// publishing `Finished`), returns its published `Finished` outcome or
  /// synthesizes a `Recoverable` outcome immediately so callers cannot livelock.
  pub async fn wait_for_finished(
    &self,
    min_action: ShutdownAction,
    min_sequence: u64,
    deadline: Duration,
  ) -> ShutdownWait {
    let synthesize_dead = || {
      ShutdownWait::Finished(ShutdownOutcome {
        action: self
          .inner
          .intent
          .action()
          .map_or(min_action, |a| a.max(min_action)),
        exit_class: ShutdownExitClass::Recoverable,
        handled_sequence: self.inner.intent.sequence().max(min_sequence),
        full_save_ok: None,
        detail: Some("coordinator exited without publishing Finished".to_string()),
      })
    };
    let matches_target = |outcome: &ShutdownOutcome| {
      outcome.action >= min_action && outcome.handled_sequence >= min_sequence
    };
    let mut rx = self.subscribe_state();
    let waited = tokio::time::timeout(
      deadline,
      rx.wait_for(|state| {
        !self.inner.coordinator_alive.load(Ordering::SeqCst)
          || matches!(state, ShutdownState::Finished(outcome) if matches_target(outcome))
      }),
    )
    .await;
    match waited {
      Ok(Ok(guard)) => match &*guard {
        ShutdownState::Finished(outcome) if matches_target(outcome) => {
          ShutdownWait::Finished(outcome.clone())
        }
        _ if !self.inner.coordinator_alive.load(Ordering::SeqCst) => synthesize_dead(),
        _ => ShutdownWait::TimedOut,
      },
      Ok(Err(_)) => match self.state() {
        ShutdownState::Finished(outcome) if matches_target(&outcome) => {
          ShutdownWait::Finished(outcome)
        }
        _ => synthesize_dead(),
      },
      Err(_) => {
        if !self.inner.coordinator_alive.load(Ordering::SeqCst) {
          match self.state() {
            ShutdownState::Finished(outcome) if matches_target(&outcome) => {
              ShutdownWait::Finished(outcome)
            }
            _ => synthesize_dead(),
          }
        } else {
          ShutdownWait::TimedOut
        }
      }
    }
  }

  /// Awaits the first `ShutdownState::Finished(_)` publication, including
  /// `Finished(StopServer)` where all owned backend resources are settled and
  /// the desktop shell remains open to notify the UI (`backend:stopped`).
  /// Callers waiting for final process exit should use [`Self::wait_for_finished`]
  /// with `ShutdownAction::Quit` or `ShutdownAction::Restart`.
  pub async fn wait_for_any_finished(&self) -> ShutdownOutcome {
    let mut rx = self.subscribe_state();
    let _ = rx
      .wait_for(|state| matches!(state, ShutdownState::Finished(_)))
      .await;
    match self.state() {
      ShutdownState::Finished(outcome) => outcome,
      _ => ShutdownOutcome {
        action: self
          .inner
          .intent
          .action()
          .unwrap_or(ShutdownAction::StopServer),
        exit_class: ShutdownExitClass::Recoverable,
        handled_sequence: self.inner.intent.sequence(),
        full_save_ok: None,
        detail: Some("coordinator exited without publishing Finished".to_string()),
      },
    }
  }
}
