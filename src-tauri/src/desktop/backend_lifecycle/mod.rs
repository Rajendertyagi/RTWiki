//! Authoritative read-only projection of Rust backend lifecycle state (`P2-5`, `A4`).
//!
//! Owns zero shutdown logic of its own: projects `ShutdownIntent` + the existing
//! persistent coordinator's `ShutdownState` watch channel into a single
//! serialized `tokio::sync::watch` snapshot with a monotonic `transitionId` and
//! generation guard, and emits `backend:lifecycle` as a wake-up notification.

use crate::core::shutdown_intent::{LifecycleCause, ShutdownAction, ShutdownIntentSnapshot};
use crate::shell::lifecycle::ShutdownState;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tokio::sync::watch;

pub(crate) mod shell;
pub(crate) use shell::{on_entry_published, publish_failure};

/// Tauri wake-up notification emitted whenever `BackendLifecycleSnapshot.transition_id` advances.
pub(crate) const BACKEND_LIFECYCLE_EVENT: &str = "backend:lifecycle";

/// High-level lifecycle state exposed to all three UI surfaces (React overlay,
/// RestoreStatusBanner consumer, and bundled recovery shell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum BackendLifecycleState {
  Starting,
  Running,
  Stopping,
  Stopped,
  Failed,
}

/// Authoritative point-in-time lifecycle snapshot serialized over Tauri IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackendLifecycleSnapshot {
  pub(crate) transition_id: u64,
  pub(crate) state: BackendLifecycleState,
  pub(crate) initiating_cause: Option<LifecycleCause>,
  pub(crate) effective_action: Option<ShutdownAction>,
  pub(crate) fatal: bool,
  pub(crate) server_available: bool,
  pub(crate) resources_settled: bool,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) message: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) failure_reason: Option<String>,
  pub(crate) at: String,
}

/// Fields computed for a candidate snapshot update prior to assigning `transition_id` and `at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LifecycleUpdate {
  pub(crate) state: BackendLifecycleState,
  pub(crate) initiating_cause: Option<LifecycleCause>,
  pub(crate) effective_action: Option<ShutdownAction>,
  pub(crate) fatal: bool,
  pub(crate) server_available: bool,
  pub(crate) resources_settled: bool,
  pub(crate) message: Option<String>,
  pub(crate) failure_reason: Option<String>,
}

impl LifecycleUpdate {
  fn same_semantics(&self, current: &BackendLifecycleSnapshot) -> bool {
    self.state == current.state
      && self.initiating_cause == current.initiating_cause
      && self.effective_action == current.effective_action
      && self.fatal == current.fatal
      && self.server_available == current.server_available
      && self.resources_settled == current.resources_settled
      && self.message == current.message
      && self.failure_reason == current.failure_reason
  }
}

struct PublisherState {
  generation: u64,
  transition_id: u64,
  current: BackendLifecycleSnapshot,
}

/// Process-owned single publisher for authoritative backend lifecycle snapshots.
pub(crate) struct BackendLifecycle {
  inner: Mutex<PublisherState>,
  tx: watch::Sender<BackendLifecycleSnapshot>,
}

impl Default for BackendLifecycle {
  fn default() -> Self {
    Self::new()
  }
}

impl BackendLifecycle {
  pub(crate) fn new() -> Self {
    let initial = BackendLifecycleSnapshot {
      transition_id: 1,
      state: BackendLifecycleState::Starting,
      initiating_cause: None,
      effective_action: None,
      fatal: false,
      server_available: false,
      resources_settled: false,
      message: None,
      failure_reason: None,
      at: now_iso(),
    };
    let (tx, _) = watch::channel(initial.clone());
    Self {
      inner: Mutex::new(PublisherState {
        generation: 0,
        transition_id: 1,
        current: initial,
      }),
      tx,
    }
  }

  /// Latest authoritative snapshot (retained even with zero active receivers).
  pub(crate) fn snapshot(&self) -> BackendLifecycleSnapshot {
    self.tx.borrow().clone()
  }

  /// Subscribes to the latest-state watch channel (primarily for tests).
  #[cfg(test)]
  pub(crate) fn subscribe(&self) -> watch::Receiver<BackendLifecycleSnapshot> {
    self.tx.subscribe()
  }

  /// Advances the active source generation, retiring any older watcher/source.
  pub(crate) fn advance_generation(&self) -> u64 {
    let mut guard = self
      .inner
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.generation = guard.generation.saturating_add(1);
    guard.generation
  }

  /// Serializes generation check, snapshot computation, `transition_id` bump,
  /// and `watch::Sender::send_replace()` under one mutex so concurrent callers
  /// can never stamp stale state with a newer `transition_id`.
  pub(crate) fn publish_for_generation(
    &self,
    expected_generation: u64,
    build: impl FnOnce(&BackendLifecycleSnapshot) -> LifecycleUpdate,
  ) -> Option<BackendLifecycleSnapshot> {
    self.publish_inner(Some(expected_generation), build)
  }

  /// Publishes an update against the current generation (used for shell-level
  /// settlement failures that outlive a specific backend watcher).
  pub(crate) fn publish_current(
    &self,
    build: impl FnOnce(&BackendLifecycleSnapshot) -> LifecycleUpdate,
  ) -> Option<BackendLifecycleSnapshot> {
    self.publish_inner(None, build)
  }

  fn publish_inner(
    &self,
    expected_generation: Option<u64>,
    build: impl FnOnce(&BackendLifecycleSnapshot) -> LifecycleUpdate,
  ) -> Option<BackendLifecycleSnapshot> {
    let mut guard = self
      .inner
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(expected) = expected_generation {
      if expected != guard.generation {
        return None;
      }
    }
    let update = build(&guard.current);
    if update.same_semantics(&guard.current) {
      return None;
    }
    guard.transition_id = guard.transition_id.saturating_add(1);
    let next = BackendLifecycleSnapshot {
      transition_id: guard.transition_id,
      state: update.state,
      initiating_cause: update.initiating_cause,
      effective_action: update.effective_action,
      fatal: update.fatal,
      server_available: update.server_available,
      resources_settled: update.resources_settled,
      message: update.message,
      failure_reason: update.failure_reason,
      at: now_iso(),
    };
    guard.current = next.clone();
    self.tx.send_replace(next.clone());
    Some(next)
  }
}

pub(super) fn now_iso() -> String {
  Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Pure projection from coordinator `ShutdownState` + `ShutdownIntentSnapshot`
/// + live availability/settlement flags into a [`LifecycleUpdate`].
pub(crate) fn project_coordinator_state(
  shutdown_state: &ShutdownState,
  intent: &ShutdownIntentSnapshot,
  server_available: bool,
  has_owned_work: bool,
  startup_failure_message: Option<&str>,
) -> LifecycleUpdate {
  match shutdown_state {
    ShutdownState::Running => {
      if let Some(msg) = startup_failure_message {
        return LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent.initiating_cause.or(Some(LifecycleCause::Startup)),
          effective_action: intent.action,
          fatal: true,
          server_available,
          resources_settled: !has_owned_work,
          message: Some(msg.to_string()),
          failure_reason: Some(msg.to_string()),
        };
      }
      let state = if intent.action.is_some() {
        BackendLifecycleState::Stopping
      } else {
        BackendLifecycleState::Running
      };
      LifecycleUpdate {
        state,
        initiating_cause: intent.initiating_cause,
        effective_action: intent.action,
        fatal: intent.fatal,
        server_available,
        resources_settled: !has_owned_work,
        message: None,
        failure_reason: None,
      }
    }
    ShutdownState::Pending(_) => {
      if let Some(msg) = startup_failure_message {
        return LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent.initiating_cause.or(Some(LifecycleCause::Startup)),
          effective_action: intent.action,
          fatal: true,
          server_available,
          resources_settled: false,
          message: Some(msg.to_string()),
          failure_reason: Some(msg.to_string()),
        };
      }
      LifecycleUpdate {
        state: BackendLifecycleState::Stopping,
        initiating_cause: intent.initiating_cause,
        effective_action: intent.action,
        fatal: intent.fatal,
        server_available,
        resources_settled: false,
        message: None,
        failure_reason: None,
      }
    }
    ShutdownState::Finished(outcome) => {
      if let Some(msg) = startup_failure_message {
        return LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent.initiating_cause.or(Some(LifecycleCause::Startup)),
          effective_action: Some(outcome.action),
          fatal: true,
          server_available: false,
          resources_settled: true,
          message: Some(msg.to_string()),
          failure_reason: outcome.detail.clone().or_else(|| Some(msg.to_string())),
        };
      }
      LifecycleUpdate {
        state: BackendLifecycleState::Stopped,
        initiating_cause: intent.initiating_cause,
        effective_action: Some(outcome.action),
        fatal: intent.fatal || outcome.exit_code != 0,
        server_available: false,
        resources_settled: true,
        message: outcome.detail.clone(),
        failure_reason: None,
      }
    }
    ShutdownState::CoordinatorFailed { detail } => LifecycleUpdate {
      state: BackendLifecycleState::Failed,
      initiating_cause: intent.initiating_cause.or(Some(LifecycleCause::Crash)),
      effective_action: intent.action,
      fatal: true,
      server_available,
      resources_settled: false,
      message: Some(
        startup_failure_message
          .map(|m| m.to_string())
          .unwrap_or_else(|| detail.clone()),
      ),
      failure_reason: Some(detail.clone()),
    },
  }
}

#[cfg(test)]
mod tests;
