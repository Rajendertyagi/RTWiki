//! Tauri shell integration for authoritative backend lifecycle publication
//! (`P2-5`, `A4`): centralized `BackendSlot` outcome publication, coordinator
//! watch tasks, failure reporting, and the read-only `get_backend_lifecycle` IPC
//! command.

use super::{
  now_iso, project_coordinator_state, BackendLifecycle, BackendLifecycleSnapshot,
  BackendLifecycleState, LifecycleUpdate, BACKEND_LIFECYCLE_EVENT,
};
use crate::core::shutdown_intent::{LifecycleCause, ShutdownIntent};
use crate::desktop::state::{BackendEntry, ShellState};
use crate::shell::backend::EmbeddedBackend;
use crate::shell::lifecycle::{Lifecycle, ShutdownState};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};

fn emit_lifecycle(app: &AppHandle, snapshot: Option<BackendLifecycleSnapshot>) {
  if let Some(snap) = snapshot {
    let _ = app.emit(BACKEND_LIFECYCLE_EVENT, snap);
  }
}

/// Centralized publication for every `BackendSlot::publish(...)` outcome
/// (including `publish_startup_while_quitting`, recovery-quit `Stopped`,
/// `Borrowed`, and all 3 `Failed*` variants).
pub(crate) fn on_entry_published(app: &AppHandle, entry: &BackendEntry) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let lifecycle_pub = Arc::clone(&state.lifecycle);
  let intent = Arc::clone(&state.shutdown_intent);
  let gen = lifecycle_pub.advance_generation();

  match entry {
    BackendEntry::Running(backend) => {
      let snap = lifecycle_pub.publish_for_generation(gen, |_| {
        project_coordinator_state(
          &backend.shutdown_state(),
          &intent.snapshot(),
          backend.is_listening(),
          backend.has_owned_work(),
          None,
        )
      });
      emit_lifecycle(app, snap);
      spawn_running_watcher(app.clone(), Arc::clone(backend), intent, lifecycle_pub, gen);
    }
    BackendEntry::Borrowed { .. } => {
      let snap = lifecycle_pub.publish_for_generation(gen, |_| LifecycleUpdate {
        state: BackendLifecycleState::Running,
        initiating_cause: None,
        effective_action: None,
        fatal: false,
        server_available: true,
        resources_settled: true,
        message: None,
        failure_reason: None,
      });
      emit_lifecycle(app, snap);
    }
    BackendEntry::FailedSettled(message) => {
      let msg = message.clone();
      let snap = lifecycle_pub.publish_for_generation(gen, |_| {
        let intent_snap = intent.snapshot();
        LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent_snap
            .initiating_cause
            .or(Some(LifecycleCause::Startup)),
          effective_action: intent_snap.action,
          fatal: true,
          server_available: false,
          resources_settled: true,
          message: Some(msg.clone()),
          failure_reason: Some(msg),
        }
      });
      emit_lifecycle(app, snap);
    }
    BackendEntry::FailedUnsettled { message, .. } => {
      let msg = message.clone();
      let snap = lifecycle_pub.publish_for_generation(gen, |_| {
        let intent_snap = intent.snapshot();
        LifecycleUpdate {
          state: BackendLifecycleState::Failed,
          initiating_cause: intent_snap
            .initiating_cause
            .or(Some(LifecycleCause::Startup)),
          effective_action: intent_snap.action,
          fatal: true,
          server_available: false,
          resources_settled: false,
          message: Some(msg.clone()),
          failure_reason: Some(msg),
        }
      });
      emit_lifecycle(app, snap);
    }
    BackendEntry::FailedCoordinatorOwned { message, lifecycle } => {
      let msg = message.clone();
      let snap = lifecycle_pub.publish_for_generation(gen, |_| {
        project_coordinator_state(
          &lifecycle.state(),
          &intent.snapshot(),
          false,
          lifecycle.has_owned_work(),
          Some(&msg),
        )
      });
      emit_lifecycle(app, snap);
      spawn_coordinator_failed_startup_watcher(
        app.clone(),
        lifecycle.clone(),
        msg,
        intent,
        lifecycle_pub,
        gen,
      );
    }
    BackendEntry::Stopped => {
      let snap = lifecycle_pub.publish_for_generation(gen, |_| {
        let intent_snap = intent.snapshot();
        LifecycleUpdate {
          state: BackendLifecycleState::Stopped,
          initiating_cause: intent_snap.initiating_cause,
          effective_action: intent_snap.action,
          fatal: intent_snap.fatal,
          server_available: false,
          resources_settled: true,
          message: None,
          failure_reason: None,
        }
      });
      emit_lifecycle(app, snap);
    }
  }
}

/// Publishes a shell-level lifecycle failure (e.g. exit-executor settlement
/// failure or pre-slot startup fallback) without overwriting the first-writer
/// `initiating_cause`.
pub(crate) fn publish_failure(
  app: &AppHandle,
  fallback_cause: LifecycleCause,
  message: impl Into<String>,
  fatal: bool,
) {
  let msg = message.into();
  log::error!("{msg}");
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let snap = state
    .lifecycle
    .publish_shell_failure(fallback_cause, msg.clone(), fatal, |current| {
      let intent_snap = state.shutdown_intent.snapshot();
      let server_available = match state.backend.try_get() {
        Some(BackendEntry::Running(backend)) => backend.is_listening(),
        Some(BackendEntry::Borrowed { .. }) => true,
        _ => false,
      };
      let resources_settled = !state.has_owned_work();
      LifecycleUpdate {
        state: BackendLifecycleState::Failed,
        initiating_cause: intent_snap
          .initiating_cause
          .or(current.initiating_cause)
          .or(Some(fallback_cause)),
        effective_action: intent_snap.action.or(current.effective_action),
        fatal: fatal || intent_snap.fatal || current.fatal,
        server_available,
        resources_settled,
        message: Some(msg.clone()),
        failure_reason: Some(msg),
      }
    });
  emit_lifecycle(app, snap);
}

fn spawn_running_watcher(
  app: AppHandle,
  backend: Arc<EmbeddedBackend>,
  intent: Arc<ShutdownIntent>,
  lifecycle_pub: Arc<BackendLifecycle>,
  generation: u64,
) {
  tauri::async_runtime::spawn(async move {
    let mut state_rx = backend.subscribe_shutdown_state();
    let mut gen_rx = lifecycle_pub.subscribe_generation();
    let mut latched_stop = false;

    loop {
      if *gen_rx.borrow_and_update() != generation {
        break;
      }
      let current_shutdown = state_rx.borrow_and_update().clone();
      let seen_seq = intent.sequence();

      if let ShutdownState::Finished(ref outcome) = current_shutdown {
        if !latched_stop {
          latched_stop = true;
          log::info!(
            "Backend stopped ({:?}, {:?}, full save: {:?})",
            outcome.action,
            outcome.exit_class,
            outcome.full_save_ok
          );
          crate::desktop::restore_ipc::latch_last_terminal_restore(&app, outcome.action);
        }
      }

      let published = lifecycle_pub.publish_for_generation(generation, |_| {
        project_coordinator_state(
          &backend.shutdown_state(),
          &intent.snapshot(),
          backend.is_listening(),
          backend.has_owned_work(),
          None,
        )
      });
      emit_lifecycle(&app, published);

      tokio::select! {
        res = gen_rx.changed() => {
          if res.is_err() || *gen_rx.borrow_and_update() != generation {
            break;
          }
        }
        res = state_rx.changed() => {
          if res.is_err() {
            break;
          }
        }
        _ = intent.wait_for_change(seen_seq) => {}
      }
    }
  });
}

fn spawn_coordinator_failed_startup_watcher(
  app: AppHandle,
  lifecycle: Lifecycle,
  startup_message: String,
  intent: Arc<ShutdownIntent>,
  lifecycle_pub: Arc<BackendLifecycle>,
  generation: u64,
) {
  tauri::async_runtime::spawn(async move {
    let mut state_rx = lifecycle.subscribe_state();
    let mut gen_rx = lifecycle_pub.subscribe_generation();

    loop {
      if *gen_rx.borrow_and_update() != generation {
        break;
      }
      let _ = state_rx.borrow_and_update();
      let seen_seq = intent.sequence();

      let published = lifecycle_pub.publish_for_generation(generation, |_| {
        project_coordinator_state(
          &lifecycle.state(),
          &intent.snapshot(),
          false,
          lifecycle.has_owned_work(),
          Some(&startup_message),
        )
      });
      emit_lifecycle(&app, published);

      tokio::select! {
        res = gen_rx.changed() => {
          if res.is_err() || *gen_rx.borrow_and_update() != generation {
            break;
          }
        }
        res = state_rx.changed() => {
          if res.is_err() {
            break;
          }
        }
        _ = intent.wait_for_change(seen_seq) => {}
      }
    }
  });
}

/// Authoritative read-only IPC snapshot of the backend lifecycle state.
#[tauri::command]
pub(crate) fn get_backend_lifecycle(app: AppHandle) -> BackendLifecycleSnapshot {
  app
    .try_state::<ShellState>()
    .map(|state| state.lifecycle.snapshot())
    .unwrap_or_else(|| BackendLifecycleSnapshot {
      transition_id: 0,
      state: BackendLifecycleState::Failed,
      initiating_cause: Some(LifecycleCause::Error),
      effective_action: None,
      fatal: true,
      server_available: false,
      resources_settled: false,
      message: Some("Shell state unavailable".to_string()),
      failure_reason: Some("Shell state unavailable".to_string()),
      at: now_iso(),
    })
}
