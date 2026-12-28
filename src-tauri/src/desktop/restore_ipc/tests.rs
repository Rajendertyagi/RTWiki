use super::RestoreReadiness;
use crate::core::config::RuntimePaths;
use crate::desktop::state::{
  BackendEntry, BackendSlot, ClosePromptSignal, ShellState, StartupRecoveryKind,
  StartupRecoveryPayload,
};
use crate::geom::GeometrySaver;
use crate::shell::lifecycle::StartupRecoveryGate;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

fn shell_state() -> ShellState {
  ShellState {
    paths: RuntimePaths::from_base(&std::env::temp_dir(), true),
    backend: Arc::new(BackendSlot::new()),
    port: Mutex::new(0),
    port_override: None,
    shutdown_intent: Arc::new(crate::core::shutdown_intent::ShutdownIntent::new()),
    geometry: Arc::new(GeometrySaver::new()),
    close_prompt_signal: ClosePromptSignal::new(),
    close_prompt_open: Mutex::new(None),
    window_revealed: AtomicBool::new(false),
    close_behavior: Arc::new(Mutex::new(crate::desktop::settings::CloseBehavior::Ask)),
    startup_recovery: Arc::new(StartupRecoveryGate::new()),
    startup_recovery_payload: Arc::new(Mutex::new(None)),
    last_terminal_restore: Mutex::new(None),
    redirect_in_flight: Arc::new(AtomicBool::new(false)),
    lifecycle: Arc::new(crate::desktop::backend_lifecycle::BackendLifecycle::new()),
  }
}

#[tokio::test]
async fn borrowed_backend_guard_reports_unavailable() {
  let state = shell_state();
  state.backend.publish(BackendEntry::Borrowed {
    url: "http://127.0.0.1:8080/".to_string(),
  });
  let read = super::restore_status_for_state(&state, Some("op-1".to_string())).await;
  match read {
    crate::features::backup::restore_service::RestoreStatusRead::Unavailable { detail } => {
      assert!(detail.contains("another RTWiki instance"));
    }
    other => panic!("expected Unavailable, got {other:?}"),
  }
}

#[tokio::test]
async fn latched_terminal_restore_is_returned_for_none_and_matching_id() {
  let state = shell_state();
  state.backend.publish(BackendEntry::Stopped);
  let latched = crate::features::backup::restore_service::RestoreOperationWireStatus {
    operation_id: "op-latched".to_string(),
    stage: crate::features::backup::restore_service::RestoreStage::Succeeded,
    state: "succeeded",
    candidate_filename: None,
    pre_restore_filename: Some("rtwiki.sqlite.pre-restore".to_string()),
    worker_state: crate::features::backup::restore_service::JournalWorkerState::Closed,
    updated_at: Some("2026-01-01T00:00:00.000Z".to_string()),
    detail: None,
  };
  *state.last_terminal_restore.lock().unwrap() = Some(latched.clone());

  let none = super::restore_status_for_state(&state, None).await;
  match none {
    crate::features::backup::restore_service::RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, "op-latched");
      assert!(!restore_ready);
    }
    other => panic!("expected Found, got {other:?}"),
  }

  let by_id = super::restore_status_for_state(&state, Some("op-latched".to_string())).await;
  match by_id {
    crate::features::backup::restore_service::RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, "op-latched");
      assert!(!restore_ready);
    }
    other => panic!("expected Found, got {other:?}"),
  }
}

#[test]
fn startup_recovery_payload_serializes_camel_case() {
  let payload = StartupRecoveryPayload {
    kind: StartupRecoveryKind::NeedsRecovery,
    detail: "detail".to_string(),
    data_dir: "D:/data".to_string(),
    preserved_filename: Some("rtwiki.sqlite.pre-restore".to_string()),
  };
  let value = serde_json::to_value(payload).expect("serialize");
  assert_eq!(value["kind"], "needs_recovery");
  assert_eq!(value["detail"], "detail");
  assert_eq!(value["dataDir"], "D:/data");
  assert_eq!(value["preservedFilename"], "rtwiki.sqlite.pre-restore");
}

#[test]
fn readiness_false_when_startup_recovery_payload_present() {
  let state = shell_state();
  *state.startup_recovery_payload.lock().unwrap() = Some(StartupRecoveryPayload {
    kind: StartupRecoveryKind::StartupFailed,
    detail: "boom".to_string(),
    data_dir: "D:/data".to_string(),
    preserved_filename: None,
  });
  let readiness = RestoreReadiness {
    data_dir: state.paths.data_dir.clone(),
    startup_recovery: state.startup_recovery.clone(),
    startup_recovery_payload: state.startup_recovery_payload.clone(),
    backend: state.backend.clone(),
    shutdown_intent: state.shutdown_intent.clone(),
  };
  assert!(!readiness.is_ready());
}

#[test]
fn fallback_reveal_force_reveals_when_startup_recovery_payload_present() {
  use crate::desktop::backend::{fallback_reveal_decision, FallbackReveal};
  assert_eq!(
    fallback_reveal_decision(false, true, || false),
    FallbackReveal::ForceReveal
  );
  assert_eq!(
    fallback_reveal_decision(true, true, || false),
    FallbackReveal::AlreadyRevealed
  );
}

#[test]
fn startup_failure_payload_classifies_recovery_kinds() {
  let data_dir = std::path::PathBuf::from("D:/data");
  let needs = super::startup_recovery_payload_from_error(
    &crate::shell::backend::BackendError::InterruptedRestore("Database needs recovery".to_string()),
    &data_dir,
  );
  assert_eq!(needs.kind, StartupRecoveryKind::NeedsRecovery);

  let corrupt = super::startup_recovery_payload_from_error(
    &crate::shell::backend::BackendError::Database("database disk image is malformed".to_string()),
    &data_dir,
  );
  assert_eq!(corrupt.kind, StartupRecoveryKind::CorruptDatabase);

  let interrupted = super::startup_recovery_payload_from_error(
    &crate::shell::backend::BackendError::InterruptedRestore(
      "restore was interrupted before completion".to_string(),
    ),
    &data_dir,
  );
  assert_eq!(interrupted.kind, StartupRecoveryKind::InterruptedRestore);

  let failed = super::startup_recovery_payload_from_error(
    &crate::shell::backend::BackendError::Lifecycle("boom".to_string()),
    &data_dir,
  );
  assert_eq!(failed.kind, StartupRecoveryKind::StartupFailed);
}

#[test]
fn loopback_stopped_or_recovering_tracks_owned_backend_state() {
  let state = shell_state();
  assert!(!state.is_loopback_stopped_or_recovering());

  state.backend.publish(BackendEntry::Borrowed {
    url: "http://127.0.0.1:8080/".to_string(),
  });
  assert!(!state.is_loopback_stopped_or_recovering());

  let stopped = shell_state();
  stopped.backend.publish(BackendEntry::Stopped);
  assert!(stopped.is_loopback_stopped_or_recovering());

  let failed = shell_state();
  failed
    .backend
    .publish(BackendEntry::FailedSettled("boom".to_string()));
  assert!(failed.is_loopback_stopped_or_recovering());

  let recovering = shell_state();
  *recovering.startup_recovery_payload.lock().unwrap() = Some(StartupRecoveryPayload {
    kind: StartupRecoveryKind::NeedsRecovery,
    detail: "needs recovery".to_string(),
    data_dir: "D:/data".to_string(),
    preserved_filename: None,
  });
  assert!(recovering.is_loopback_stopped_or_recovering());
}

#[tokio::test]
async fn latch_last_terminal_restore_captures_stop_server_outcomes_without_global_mutation() {
  use crate::core::shutdown_intent::ShutdownAction;
  use crate::features::backup::restore_service::{
    JournalWorkerState, RestoreOperationWireStatus, RestoreStage, RestoreStatusRead,
  };

  let recoverable_failed = RestoreOperationWireStatus {
    operation_id: "op-open-failed".to_string(),
    stage: RestoreStage::Failed,
    state: "failed",
    candidate_filename: Some("backup.sqlite".to_string()),
    pre_restore_filename: None,
    worker_state: JournalWorkerState::Reopened,
    updated_at: None,
    detail: Some("rollback succeeded".to_string()),
  };
  let succeeded = RestoreOperationWireStatus {
    operation_id: "op-stop-server-latch".to_string(),
    stage: RestoreStage::Succeeded,
    state: "succeeded",
    candidate_filename: Some("backup.sqlite".to_string()),
    pre_restore_filename: Some("rtwiki.sqlite.pre-restore".to_string()),
    worker_state: JournalWorkerState::Closed,
    updated_at: Some("2026-12-26T00:00:00.000Z".to_string()),
    detail: None,
  };

  let state = shell_state();
  state.backend.publish(BackendEntry::Stopped);

  // Non-StopServer actions must not latch.
  super::latch_last_terminal_restore_with(&state, ShutdownAction::Quit, |_| {
    Some(succeeded.clone())
  });
  assert!(state.last_terminal_restore.lock().unwrap().is_none());

  // Unrelated StopServer (not requested by a restore) must not latch an older restore.
  super::latch_last_terminal_restore_with(&state, ShutdownAction::StopServer, |_| {
    Some(succeeded.clone())
  });
  assert!(state.last_terminal_restore.lock().unwrap().is_none());

  // Recoverable open/reopened failures do not trigger StopServer and must not be latched.
  state
    .shutdown_intent
    .request_stop_for_restore("op-open-failed");
  super::latch_last_terminal_restore_with(&state, ShutdownAction::StopServer, |id| {
    assert_eq!(id, "op-open-failed");
    Some(recoverable_failed)
  });
  assert!(state.last_terminal_restore.lock().unwrap().is_none());

  // StopServer latches synchronously only for the exact restore operation that triggered it.
  let restore_state = shell_state();
  restore_state.backend.publish(BackendEntry::Stopped);
  restore_state
    .shutdown_intent
    .request_stop_for_restore("op-stop-server-latch");
  super::latch_last_terminal_restore_with(&restore_state, ShutdownAction::StopServer, |id| {
    assert_eq!(id, "op-stop-server-latch");
    Some(succeeded.clone())
  });
  let latched = restore_state
    .last_terminal_restore
    .lock()
    .unwrap()
    .clone()
    .expect("latched terminal restore");
  assert_eq!(latched.operation_id, "op-stop-server-latch");
  assert_eq!(latched.stage, RestoreStage::Succeeded);
  assert_eq!(latched.state, "succeeded");

  // Both no-ID and by-ID IPC reads return the latched status with restoreReady: false.
  for query in [None, Some("op-stop-server-latch".to_string())] {
    match super::restore_status_for_state(&restore_state, query).await {
      RestoreStatusRead::Found {
        operation,
        restore_ready,
      } => {
        assert_eq!(operation.operation_id, "op-stop-server-latch");
        assert_eq!(operation.state, "succeeded");
        assert!(!restore_ready);
      }
      other => panic!("expected Found, got {other:?}"),
    }
  }
}

#[test]
fn restore_status_read_serializes_kind_tag_and_camel_case_fields() {
  use crate::features::backup::restore_service::{
    JournalWorkerState, RestoreOperationWireStatus, RestoreStage, RestoreStatusRead,
  };

  let found = serde_json::to_value(RestoreStatusRead::Found {
    operation: RestoreOperationWireStatus {
      operation_id: "op-wire".to_string(),
      stage: RestoreStage::NeedsRecovery,
      state: "needs_recovery",
      candidate_filename: None,
      pre_restore_filename: Some("rtwiki.pre-restore".to_string()),
      worker_state: JournalWorkerState::Closed,
      updated_at: None,
      detail: Some("recovery required".to_string()),
    },
    restore_ready: false,
  })
  .expect("serialize found");
  assert_eq!(found["kind"], "found");
  assert_eq!(found["restoreReady"], false);
  assert_eq!(found["operation"]["operationId"], "op-wire");
  assert_eq!(found["operation"]["stage"], "needs_recovery");
  assert_eq!(found["operation"]["state"], "needs_recovery");
  assert_eq!(found["operation"]["workerState"], "closed");

  let not_found = serde_json::to_value(RestoreStatusRead::NotFound {
    restore_ready: true,
  })
  .expect("serialize");
  assert_eq!(not_found["kind"], "not_found");
  assert_eq!(not_found["restoreReady"], true);

  let unavailable = serde_json::to_value(RestoreStatusRead::Unavailable {
    detail: "busy".to_string(),
  })
  .expect("serialize");
  assert_eq!(unavailable["kind"], "unavailable");
  assert_eq!(unavailable["detail"], "busy");
}

#[test]
fn startup_recovery_mode_requires_desktop_and_payload() {
  use crate::desktop::backend::should_enter_startup_recovery;
  assert!(should_enter_startup_recovery(false, true));
  assert!(!should_enter_startup_recovery(true, true));
  assert!(!should_enter_startup_recovery(false, false));
  assert!(!should_enter_startup_recovery(true, false));
}

#[tokio::test]
async fn restart_handoff_missing_window_returns_error_and_triggers_recovery() {
  use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
  use std::sync::{Arc, Mutex};

  let intent = ShutdownIntent::new();
  let recovery_calls: Arc<Mutex<Vec<(u16, String)>>> = Arc::new(Mutex::new(Vec::new()));
  let recovery_sink = Arc::clone(&recovery_calls);

  let err = super::handoff_restarted_window::<(), _, _, _>(
    4567,
    None,
    &intent,
    |_, _| async { Ok(()) },
    move |port, detail| {
      recovery_sink
        .lock()
        .unwrap()
        .push((port, detail.to_string()));
    },
  )
  .await
  .expect_err("missing window must return an honest error");

  let message = err.to_string();
  assert!(
    message.contains("4567"),
    "error should mention port: {message}"
  );
  assert!(
    message.contains("main window is unavailable"),
    "error should explain missing window: {message}"
  );
  {
    let calls = recovery_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, 4567);
    assert_eq!(calls[0].1, "main window is unavailable");
  }

  // When shutdown is underway, missing window returns shutdown error without showing recovery dialog.
  intent.request(ShutdownAction::Quit);
  let shutdown_calls: Arc<Mutex<Vec<(u16, String)>>> = Arc::new(Mutex::new(Vec::new()));
  let shutdown_sink = Arc::clone(&shutdown_calls);
  let shutdown_err = super::handoff_restarted_window::<(), _, _, _>(
    4567,
    None,
    &intent,
    |_, _| async { Ok(()) },
    move |port, detail| {
      shutdown_sink
        .lock()
        .unwrap()
        .push((port, detail.to_string()));
    },
  )
  .await
  .expect_err("missing window during shutdown must return shutdown error");

  assert!(
    shutdown_err.to_string().contains("has stopped"),
    "unexpected shutdown error: {shutdown_err}"
  );
  assert!(
    shutdown_calls.lock().unwrap().is_empty(),
    "recovery dialog must not trigger during shutdown"
  );
}
