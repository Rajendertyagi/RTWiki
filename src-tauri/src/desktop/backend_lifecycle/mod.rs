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

#[derive(Debug, Clone, PartialEq, Eq)]
struct ShellFailure {
  fallback_cause: LifecycleCause,
  message: String,
  fatal: bool,
}

fn apply_shell_failure(
  update: &mut LifecycleUpdate,
  current: &BackendLifecycleSnapshot,
  shell_failure: &ShellFailure,
) {
  update.state = BackendLifecycleState::Failed;
  update.initiating_cause = update
    .initiating_cause
    .or(current.initiating_cause)
    .or(Some(shell_failure.fallback_cause));
  update.fatal = update.fatal || shell_failure.fatal;
  if update.message.is_none() {
    update.message = Some(shell_failure.message.clone());
  }
  if update.failure_reason.is_none() {
    update.failure_reason = Some(shell_failure.message.clone());
  }
}

struct PublisherState {
  generation: u64,
  transition_id: u64,
  shell_failure: Option<ShellFailure>,
}

/// Process-owned single publisher for authoritative backend lifecycle snapshots.
pub(crate) struct BackendLifecycle {
  inner: Mutex<PublisherState>,
  tx: watch::Sender<BackendLifecycleSnapshot>,
  gen_tx: watch::Sender<u64>,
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
    let (tx, _) = watch::channel(initial);
    let (gen_tx, _) = watch::channel(0u64);
    Self {
      inner: Mutex::new(PublisherState {
        generation: 0,
        transition_id: 1,
        shell_failure: None,
      }),
      tx,
      gen_tx,
    }
  }

  /// Latest authoritative snapshot (retained even with zero active receivers).
  pub(crate) fn snapshot(&self) -> BackendLifecycleSnapshot {
    self.tx.borrow().clone()
  }

  /// Subscribes to the generation watch channel so retired watchers terminate promptly.
  pub(crate) fn subscribe_generation(&self) -> watch::Receiver<u64> {
    self.gen_tx.subscribe()
  }

  /// Subscribes to the latest-state watch channel (primarily for tests).
  #[cfg(test)]
  pub(crate) fn subscribe(&self) -> watch::Receiver<BackendLifecycleSnapshot> {
    self.tx.subscribe()
  }

  /// Advances the active source generation, clearing any non-fatal prior-generation
  /// shell failure (fatal shell failures remain sticky so a concurrent settlement
  /// crash published before generation advancement can never be lost) and waking
  /// retired watcher tasks so they terminate and drop owned refs.
  pub(crate) fn advance_generation(&self) -> u64 {
    let mut guard = self
      .inner
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.generation = guard.generation.saturating_add(1);
    if !guard.shell_failure.as_ref().is_some_and(|sf| sf.fatal) {
      guard.shell_failure = None;
    }
    let next_gen = guard.generation;
    self.gen_tx.send_replace(next_gen);
    next_gen
  }

  /// Serializes generation check, snapshot computation, `transition_id` bump,
  /// and `watch::Sender::send_if_modified()` under one mutex so concurrent callers
  /// can never stamp stale state with a newer `transition_id`.
  pub(crate) fn publish_for_generation(
    &self,
    expected_generation: u64,
    build: impl FnOnce(&BackendLifecycleSnapshot) -> LifecycleUpdate,
  ) -> Option<BackendLifecycleSnapshot> {
    self.publish_inner(Some(expected_generation), None, build)
  }

  /// Records an authoritative shell-level failure for the current generation and
  /// publishes it immediately. Subsequent coordinator projections in the same
  /// generation preserve this failure instead of overwriting it.
  pub(crate) fn publish_shell_failure(
    &self,
    fallback_cause: LifecycleCause,
    message: String,
    fatal: bool,
    build: impl FnOnce(&BackendLifecycleSnapshot) -> LifecycleUpdate,
  ) -> Option<BackendLifecycleSnapshot> {
    self.publish_inner(
      None,
      Some(ShellFailure {
        fallback_cause,
        message,
        fatal,
      }),
      build,
    )
  }

  fn publish_inner(
    &self,
    expected_generation: Option<u64>,
    new_shell_failure: Option<ShellFailure>,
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
    if let Some(incoming) = new_shell_failure {
      match guard.shell_failure.as_mut() {
        Some(existing) => {
          if !existing.fatal || incoming.fatal {
            existing.message = incoming.message;
          }
          existing.fatal |= incoming.fatal;
        }
        None => {
          guard.shell_failure = Some(incoming);
        }
      }
    }
    let shell_failure = guard.shell_failure.as_ref();
    let mut published: Option<BackendLifecycleSnapshot> = None;
    let mut build_opt = Some(build);
    let next_transition_id = guard.transition_id.saturating_add(1);
    let modified = self.tx.send_if_modified(|current| {
      let mut update = build_opt.take().expect("send_if_modified runs once")(current);
      if let Some(sf) = shell_failure {
        apply_shell_failure(&mut update, current, sf);
      }
      if update.same_semantics(current) {
        return false;
      }
      let next = BackendLifecycleSnapshot {
        transition_id: next_transition_id,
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
      *current = next.clone();
      published = Some(next);
      true
    });
    if modified {
      guard.transition_id = next_transition_id;
    }
    published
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
      let effective_action = intent.action.or(Some(outcome.action));
      if let Some(msg) = startup_failure_message {
        return LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent.initiating_cause.or(Some(LifecycleCause::Startup)),
          effective_action,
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
        effective_action,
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
