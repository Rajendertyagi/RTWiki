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
