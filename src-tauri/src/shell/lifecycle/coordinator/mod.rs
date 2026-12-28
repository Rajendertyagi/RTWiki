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
  Lifecycle, LifecycleInner, PendingReason, ShutdownOutcome, ShutdownState, ShutdownWait,
};
use crate::core::config::{SHUTDOWN_DRAIN_TIMEOUT_MS, SHUTDOWN_FULL_SAVE_TIMEOUT_MS};
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// RAII guard ensuring that if the persistent coordinator task ever panics or
/// unwinds before publishing a genuine terminal `Finished` outcome, admission
/// stays closed and waiters wake with non-terminal `CoordinatorFailed` rather
/// than fabricating `Finished` (`C-01`).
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
    self.inner.restore_gate.close_admission();
    self.inner.backup_gate.close_admission();
    self.inner.logger.error(
      "Shutdown coordinator exited unexpectedly",
      &[("event", json!("shutdown_coordinator_panic"))],
    );
    self.inner.logger.flush();
    self
      .inner
      .state_tx
      .send_replace(ShutdownState::CoordinatorFailed {
        detail: "shutdown coordinator exited unexpectedly".to_string(),
      });
  }
}

/// Spawns the single persistent coordinator task for `inner`.
pub(super) fn spawn_coordinator(inner: Arc<LifecycleInner>) {
  inner.restore_gate.attach_coordinator();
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
  let mut observed_settlement_seq = inner.restore_gate.settlement_seq();

  // Idle / Running loop: continuously observe either a shutdown intent or
  // the registered restore task's full lifetime (`GC-C2`, `H-01`).
  loop {
    let snap = inner.intent.snapshot();
    if snap.action.is_some() {
      break;
    }
    let seen_seq = snap.sequence;
    restore_watch::await_or_observe_restore(
      &inner,
      seen_seq,
      &mut phase_rx,
      &mut observed_settlement_seq,
    )
    .await;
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
  /// `Lifecycle::start` and is draining owned resources (`GC-C1`, `F3`).
  /// Never overwrites `Finished` or `CoordinatorFailed`.
  pub fn enter_startup_settling(&self) {
    self.inner.state_tx.send_if_modified(|state| {
      if matches!(
        state,
        ShutdownState::Finished(_) | ShutdownState::CoordinatorFailed { .. }
      ) {
        false
      } else {
        *state = ShutdownState::Pending(PendingReason::StartupSettling);
        true
      }
    });
  }

  #[cfg(test)]
  pub(crate) fn fail_coordinator_for_test(&self, detail: &str) {
    self.inner.coordinator_alive.store(false, Ordering::SeqCst);
    self
      .inner
      .state_tx
      .send_replace(ShutdownState::CoordinatorFailed {
        detail: detail.to_string(),
      });
  }

  /// Test-only lifecycle handle already in `CoordinatorFailed` state, with no
  /// listener/schedule/parser resources. Avoids starting a real lifecycle.
  #[cfg(test)]
  pub(crate) fn coordinator_failed_fixture(
    worker: Arc<crate::core::db::DbWorker>,
    data_dir: std::path::PathBuf,
    intent: Arc<ShutdownIntent>,
  ) -> Self {
    let (state_tx, _) = watch::channel(ShutdownState::CoordinatorFailed {
      detail: "injected coordinator crash".to_string(),
    });
    let restore_gate = crate::features::backup::RestoreGate::new();
    let backup_gate = crate::features::backup::BackupGate::with_restore_gate(restore_gate.clone());
    Self {
      inner: Arc::new(LifecycleInner {
        data_dir,
        worker,
        logger: crate::core::logging::create_console_logger(),
        port: 0,
        schedule: std::sync::Mutex::new(None),
        stop_accepting: None,
        flush_shell_settings: None,
        retire_parser_pool: None,
        parser_in_flight_rx: None,
        restart_lock: Arc::new(tokio::sync::Mutex::new(())),
        intent,
        startup_recovery: None,
        stopped: std::sync::atomic::AtomicBool::new(true),
        marker_owned_by_shutdown: std::sync::Mutex::new(false),
        coordinator_alive: std::sync::atomic::AtomicBool::new(false),
        restore_gate,
        backup_gate,
        state_tx,
      }),
    }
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

  /// Requests `action` with explicit first-writer-wins `cause` and awaits
  /// sequence-matched `Finished` up to `deadline`.
  pub async fn request_shutdown_with_cause(
    &self,
    action: ShutdownAction,
    cause: crate::core::shutdown_intent::LifecycleCause,
    deadline: Duration,
  ) -> ShutdownWait {
    let snap = self.inner.intent.request_with_cause(action, cause);
    self
      .wait_for_finished(action, snap.sequence, deadline)
      .await
  }

  /// Sequence-matched, cancel-safe wait for `ShutdownState::Finished` where
  /// `outcome.action >= min_action && outcome.handled_sequence >= min_sequence`
  /// (`GC-H3`). Never manufactures `Finished`: if the coordinator task exits
  /// abnormally without publishing a matching `Finished`, returns
  /// [`ShutdownWait::CoordinatorFailed`] (`C-01`).
  pub async fn wait_for_finished(
    &self,
    min_action: ShutdownAction,
    min_sequence: u64,
    deadline: Duration,
  ) -> ShutdownWait {
    let failed_wait = |state: &ShutdownState| match state {
      ShutdownState::CoordinatorFailed { detail } => {
        ShutdownWait::CoordinatorFailed(detail.clone())
      }
      _ => ShutdownWait::CoordinatorFailed(
        "coordinator exited without publishing Finished".to_string(),
      ),
    };
    let matches_target = |outcome: &ShutdownOutcome| {
      // Fatal Quit (`exit_code != 0`) overrides uncommitted Restart (`F1`), so a
      // waiter targeting `Restart` wakes with the committed fatal Quit outcome.
      let action_satisfied = outcome.action >= min_action
        || (outcome.action == ShutdownAction::Quit && outcome.exit_code != 0);
      action_satisfied && outcome.handled_sequence >= min_sequence
    };
    let mut rx = self.subscribe_state();
    let waited = tokio::time::timeout(
      deadline,
      rx.wait_for(|state| {
        !self.inner.coordinator_alive.load(Ordering::SeqCst)
          || matches!(state, ShutdownState::CoordinatorFailed { .. })
          || matches!(state, ShutdownState::Finished(outcome) if matches_target(outcome))
      }),
    )
    .await;
    match waited {
      Ok(Ok(guard)) => match &*guard {
        ShutdownState::Finished(outcome) if matches_target(outcome) => {
          ShutdownWait::Finished(outcome.clone())
        }
        other @ ShutdownState::CoordinatorFailed { .. } => failed_wait(other),
        other if !self.inner.coordinator_alive.load(Ordering::SeqCst) => failed_wait(other),
        _ => ShutdownWait::TimedOut,
      },
      Ok(Err(_)) => match self.state() {
        ShutdownState::Finished(outcome) if matches_target(&outcome) => {
          ShutdownWait::Finished(outcome)
        }
        other => failed_wait(&other),
      },
      Err(_) => match self.state() {
        ShutdownState::Finished(outcome) if matches_target(&outcome) => {
          ShutdownWait::Finished(outcome)
        }
        other @ ShutdownState::CoordinatorFailed { .. } => failed_wait(&other),
        other if !self.inner.coordinator_alive.load(Ordering::SeqCst) => failed_wait(&other),
        _ => ShutdownWait::TimedOut,
      },
    }
  }

  /// Awaits the first `ShutdownState::Finished(_)` publication, including
  /// `Finished(StopServer)` where all owned backend resources are settled and
  /// the desktop shell remains open to notify the UI (`backend:stopped`).
  /// Never fabricates `Finished` on coordinator failure (`C-01`).
  pub async fn wait_for_any_finished(&self) -> ShutdownOutcome {
    let mut rx = self.subscribe_state();
    loop {
      if rx
        .wait_for(|state| matches!(state, ShutdownState::Finished(_)))
        .await
        .is_ok()
      {
        if let ShutdownState::Finished(outcome) = self.state() {
          return outcome;
        }
      } else {
        // `self.inner.state_tx` lives as long as `&self`, so channel closure
        // is unreachable; never fabricate a terminal outcome.
        std::future::pending::<()>().await;
      }
    }
  }
}
