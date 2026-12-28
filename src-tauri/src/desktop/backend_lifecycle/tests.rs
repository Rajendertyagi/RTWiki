use super::*;
use crate::core::shutdown_intent::ShutdownIntent;
use crate::shell::lifecycle::{PendingReason, ShutdownExitClass, ShutdownOutcome};

#[test]
fn watch_retains_latest_snapshot_across_zero_receivers() {
  let pub_state = BackendLifecycle::new();
  assert_eq!(pub_state.snapshot().state, BackendLifecycleState::Starting);
  assert_eq!(pub_state.snapshot().transition_id, 1);

  let gen = pub_state.advance_generation();
  let published = pub_state
    .publish_for_generation(gen, |_| LifecycleUpdate {
      state: BackendLifecycleState::Running,
      initiating_cause: None,
      effective_action: None,
      fatal: false,
      server_available: true,
      resources_settled: false,
      message: None,
      failure_reason: None,
    })
    .expect("running transition must publish");
  assert_eq!(published.transition_id, 2);

  // Even with zero active watch receivers during WebView reload, latest snapshot is retained.
  let rx = pub_state.subscribe();
  assert_eq!(rx.borrow().transition_id, 2);
  assert_eq!(rx.borrow().state, BackendLifecycleState::Running);
  assert!(rx.borrow().server_available);
}

#[test]
fn retired_generation_updates_are_rejected_and_transition_id_is_monotonic() {
  let pub_state = BackendLifecycle::new();
  let gen1 = pub_state.advance_generation();
  let gen2 = pub_state.advance_generation();

  // Retired generation 1 is rejected.
  let rejected = pub_state.publish_for_generation(gen1, |_| LifecycleUpdate {
    state: BackendLifecycleState::Stopped,
    initiating_cause: Some(LifecycleCause::UserStop),
    effective_action: Some(ShutdownAction::StopServer),
    fatal: false,
    server_available: false,
    resources_settled: true,
    message: None,
    failure_reason: None,
  });
  assert!(rejected.is_none());
  assert_eq!(pub_state.snapshot().transition_id, 1);

  // Active generation 2 succeeds and advances transition_id monotonically.
  let accepted = pub_state
    .publish_for_generation(gen2, |_| LifecycleUpdate {
      state: BackendLifecycleState::Running,
      initiating_cause: None,
      effective_action: None,
      fatal: false,
      server_available: true,
      resources_settled: true,
      message: None,
      failure_reason: None,
    })
    .expect("active generation must publish");
  assert_eq!(accepted.transition_id, 2);

  // Identical semantic update is deduplicated (does not bump transition_id).
  let duplicate = pub_state.publish_for_generation(gen2, |_| LifecycleUpdate {
    state: BackendLifecycleState::Running,
    initiating_cause: None,
    effective_action: None,
    fatal: false,
    server_available: true,
    resources_settled: true,
    message: None,
    failure_reason: None,
  });
  assert!(duplicate.is_none());
  assert_eq!(pub_state.snapshot().transition_id, 2);
}

#[test]
fn project_coordinator_state_preserves_cause_availability_and_non_terminal_coordinator_failed() {
  let intent = ShutdownIntent::new();
  let stop_snap = intent.request_with_cause(ShutdownAction::StopServer, LifecycleCause::UserStop);

  // Pending state -> stopping, resources not yet settled.
  let pending = project_coordinator_state(
    &ShutdownState::Pending(PendingReason::ListenerDraining),
    &stop_snap,
    true,
    true,
    None,
  );
  assert_eq!(pending.state, BackendLifecycleState::Stopping);
  assert_eq!(pending.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(pending.effective_action, Some(ShutdownAction::StopServer));
  assert!(!pending.resources_settled);

  // Escalate to Quit -> initiating_cause stays UserStop, effective_action becomes Quit.
  let quit_snap = intent.request_with_cause(ShutdownAction::Quit, LifecycleCause::Exit);
  assert_eq!(quit_snap.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(quit_snap.action, Some(ShutdownAction::Quit));

  // CoordinatorFailed -> non-terminal Failed, resourcesSettled = false, fatal = true,
  // honest serverAvailable preserved, original initiating_cause preserved alongside failure_reason.
  let failed = project_coordinator_state(
    &ShutdownState::CoordinatorFailed {
      detail: "coordinator panicked".to_string(),
    },
    &quit_snap,
    true,
    true,
    None,
  );
  assert_eq!(failed.state, BackendLifecycleState::Failed);
  assert_eq!(failed.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(failed.effective_action, Some(ShutdownAction::Quit));
  assert!(failed.fatal);
  assert!(failed.server_available);
  assert!(!failed.resources_settled);
  assert_eq!(
    failed.failure_reason.as_deref(),
    Some("coordinator panicked")
  );

  // Finished -> Stopped, serverAvailable = false, resourcesSettled = true.
  let finished = project_coordinator_state(
    &ShutdownState::Finished(ShutdownOutcome {
      action: ShutdownAction::Quit,
      exit_class: ShutdownExitClass::Clean,
      handled_sequence: quit_snap.sequence,
      exit_code: 0,
      full_save_ok: Some(true),
      detail: None,
    }),
    &quit_snap,
    false,
    false,
    None,
  );
  assert_eq!(finished.state, BackendLifecycleState::Stopped);
  assert_eq!(finished.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(finished.effective_action, Some(ShutdownAction::Quit));
  assert!(!finished.server_available);
  assert!(finished.resources_settled);
}

#[test]
fn snapshot_serializes_with_expected_camel_and_kebab_case_contract() {
  let pub_state = BackendLifecycle::new();
  let gen = pub_state.advance_generation();
  let snap = pub_state
    .publish_for_generation(gen, |_| LifecycleUpdate {
      state: BackendLifecycleState::Stopped,
      initiating_cause: Some(LifecycleCause::UserStop),
      effective_action: Some(ShutdownAction::StopServer),
      fatal: false,
      server_available: false,
      resources_settled: true,
      message: Some("Stopped cleanly".to_string()),
      failure_reason: None,
    })
    .expect("must publish");
  let value = serde_json::to_value(&snap).expect("serialize snapshot");
  assert_eq!(value["transitionId"], 2);
  assert_eq!(value["state"], "stopped");
  assert_eq!(value["initiatingCause"], "user-stop");
  assert_eq!(value["effectiveAction"], "stop-server");
  assert_eq!(value["fatal"], false);
  assert_eq!(value["serverAvailable"], false);
  assert_eq!(value["resourcesSettled"], true);
  assert_eq!(value["message"], "Stopped cleanly");
  assert!(value.get("failureReason").is_none());
  assert!(value["at"].is_string());
}

#[test]
fn finished_projection_preserves_escalated_intent_action_over_completed_stop_server() {
  let intent = ShutdownIntent::new();
  let stop_snap = intent.request_with_cause(ShutdownAction::StopServer, LifecycleCause::UserStop);
  let escalated_quit = intent.request_with_cause(ShutdownAction::Quit, LifecycleCause::Exit);

  let projected = project_coordinator_state(
    &ShutdownState::Finished(ShutdownOutcome {
      action: ShutdownAction::StopServer,
      exit_class: ShutdownExitClass::Clean,
      handled_sequence: stop_snap.sequence,
      exit_code: 0,
      full_save_ok: Some(true),
      detail: None,
    }),
    &escalated_quit,
    false,
    false,
    None,
  );
  assert_eq!(projected.state, BackendLifecycleState::Stopped);
  assert_eq!(projected.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(projected.effective_action, Some(ShutdownAction::Quit));
  assert!(!projected.fatal);

  let escalated_restart = intent.request_with_cause(ShutdownAction::Restart, LifecycleCause::Exit);
  let projected_restart = project_coordinator_state(
    &ShutdownState::Finished(ShutdownOutcome {
      action: ShutdownAction::StopServer,
      exit_class: ShutdownExitClass::Clean,
      handled_sequence: stop_snap.sequence,
      exit_code: 0,
      full_save_ok: Some(true),
      detail: None,
    }),
    &escalated_restart,
    false,
    false,
    Some("startup failed"),
  );
  assert_eq!(projected_restart.state, BackendLifecycleState::Failed);
  assert_eq!(
    projected_restart.effective_action,
    Some(ShutdownAction::Restart)
  );
  assert!(projected_restart.fatal);
}

#[test]
fn shell_failure_is_not_overwritten_by_subsequent_coordinator_projection_in_same_generation() {
  let pub_state = BackendLifecycle::new();
  let gen = pub_state.advance_generation();

  let failed = pub_state
    .publish_shell_failure(
      LifecycleCause::Crash,
      "Shutdown did not settle cleanly".to_string(),
      true,
      |_| LifecycleUpdate {
        state: BackendLifecycleState::Failed,
        initiating_cause: Some(LifecycleCause::Crash),
        effective_action: Some(ShutdownAction::Quit),
        fatal: true,
        server_available: false,
        resources_settled: false,
        message: Some("Shutdown did not settle cleanly".to_string()),
        failure_reason: Some("Shutdown did not settle cleanly".to_string()),
      },
    )
    .expect("shell failure must publish");
  assert_eq!(failed.state, BackendLifecycleState::Failed);
  assert!(failed.fatal);

  // Subsequent coordinator projection in the same generation must keep Failed + fatal
  // while still allowing live action/settlement fields to update.
  let updated = pub_state
    .publish_for_generation(gen, |_| LifecycleUpdate {
      state: BackendLifecycleState::Stopped,
      initiating_cause: Some(LifecycleCause::UserStop),
      effective_action: Some(ShutdownAction::Restart),
      fatal: false,
      server_available: false,
      resources_settled: true,
      message: None,
      failure_reason: None,
    })
    .expect("live action/settlement change must still publish");
  assert_eq!(updated.state, BackendLifecycleState::Failed);
  assert!(updated.fatal);
  assert_eq!(updated.effective_action, Some(ShutdownAction::Restart));
  assert!(updated.resources_settled);
  assert_eq!(
    updated.failure_reason.as_deref(),
    Some("Shutdown did not settle cleanly")
  );

  // Advancing generation must preserve fatal shell failures so a failure published
  // between BackendSlot::publish and advance_generation() is never lost.
  let next_gen = pub_state.advance_generation();
  let still_fatal = pub_state
    .publish_for_generation(next_gen, |_| LifecycleUpdate {
      state: BackendLifecycleState::Running,
      initiating_cause: None,
      effective_action: None,
      fatal: false,
      server_available: true,
      resources_settled: false,
      message: None,
      failure_reason: None,
    })
    .expect("live availability update must still publish while preserving fatal failure");
  assert_eq!(still_fatal.state, BackendLifecycleState::Failed);
  assert!(still_fatal.fatal);
  assert!(still_fatal.server_available);
  assert_eq!(
    still_fatal.failure_reason.as_deref(),
    Some("Shutdown did not settle cleanly")
  );
}

#[test]
fn non_fatal_shell_failure_clears_on_advance_generation() {
  let pub_state = BackendLifecycle::new();
  let gen = pub_state.advance_generation();

  let failed = pub_state
    .publish_shell_failure(
      LifecycleCause::Error,
      "Transient shell warning".to_string(),
      false,
      |_| LifecycleUpdate {
        state: BackendLifecycleState::Failed,
        initiating_cause: Some(LifecycleCause::Error),
        effective_action: None,
        fatal: false,
        server_available: true,
        resources_settled: true,
        message: Some("Transient shell warning".to_string()),
        failure_reason: Some("Transient shell warning".to_string()),
      },
    )
    .expect("non-fatal shell failure must publish");
  assert_eq!(failed.state, BackendLifecycleState::Failed);
  assert!(!failed.fatal);

  let next_gen = pub_state.advance_generation();
  let clean = pub_state
    .publish_for_generation(next_gen, |_| LifecycleUpdate {
      state: BackendLifecycleState::Running,
      initiating_cause: None,
      effective_action: None,
      fatal: false,
      server_available: true,
      resources_settled: false,
      message: None,
      failure_reason: None,
    })
    .expect("new generation must publish clean Running state after non-fatal shell failure");
  assert_eq!(clean.state, BackendLifecycleState::Running);
  assert!(!clean.fatal);
  assert!(clean.failure_reason.is_none());
  assert_ne!(gen, next_gen);
}

#[tokio::test]
async fn advance_generation_wakes_and_retires_generation_watchers() {
  use std::sync::Arc;
  use std::time::Duration;

  let pub_state = Arc::new(BackendLifecycle::new());
  let gen1 = pub_state.advance_generation();
  let owned_sentinel = Arc::new(());
  let weak_sentinel = Arc::downgrade(&owned_sentinel);

  let mut gen_rx = pub_state.subscribe_generation();
  let watcher = tokio::spawn(async move {
    let _held = owned_sentinel;
    loop {
      if *gen_rx.borrow_and_update() != gen1 {
        break;
      }
      if gen_rx.changed().await.is_err() {
        break;
      }
    }
  });

  tokio::task::yield_now().await;
  assert!(weak_sentinel.upgrade().is_some());

  let gen2 = pub_state.advance_generation();
  assert!(gen2 > gen1);

  tokio::time::timeout(Duration::from_secs(2), watcher)
    .await
    .expect("retired watcher must terminate promptly")
    .expect("watcher task must not panic");
  assert!(
    weak_sentinel.upgrade().is_none(),
    "retired watcher must drop owned references"
  );
}
