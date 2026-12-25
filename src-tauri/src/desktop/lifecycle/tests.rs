use super::exit_policy::{
  decide_window_close, exit_action_for_code, should_prevent_exit, WindowCloseDecision,
};
use super::{claim_close_prompt, release_close_prompt, run_desktop_exit_executor};
use crate::core::config::RuntimePaths;
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::desktop::settings::CloseBehavior;
use crate::desktop::state::{
  BackendEntry, BackendSlot, ClosePromptClaim, ClosePromptSignal, ShellState,
};
use crate::shell::lifecycle::{
  PendingReason, ShutdownExitClass, ShutdownOutcome, ShutdownState, StartupRecoveryGate,
};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

fn finished(action: ShutdownAction) -> ShutdownState {
  ShutdownState::Finished(ShutdownOutcome {
    action,
    exit_class: ShutdownExitClass::Clean,
    handled_sequence: 1,
    full_save_ok: Some(true),
    detail: None,
  })
}

fn empty_shell_state() -> ShellState {
  ShellState {
    paths: RuntimePaths::from_base(&std::env::temp_dir(), true),
    backend: Arc::new(BackendSlot::new()),
    port: Mutex::new(0),
    shutdown_intent: Arc::new(ShutdownIntent::new()),
    geometry: Arc::new(crate::geom::GeometrySaver::new()),
    close_prompt_signal: ClosePromptSignal::new(),
    close_prompt_open: Mutex::new(None),
    window_revealed: AtomicBool::new(false),
    close_behavior: Arc::new(Mutex::new(CloseBehavior::Ask)),
    startup_recovery: Arc::new(StartupRecoveryGate::new()),
  }
}

/// Authoritative 8-row `should_prevent_exit` truth table (`plan Â§9.2 Group C`).
#[test]
fn should_prevent_exit_matches_all_eight_truth_table_rows() {
  let pending_recovery = ShutdownState::Pending(PendingReason::StartupRecovery);
  let pending_startup = ShutdownState::Pending(PendingReason::StartupSettling);
  let finished_stop = finished(ShutdownAction::StopServer);
  let finished_quit = finished(ShutdownAction::Quit);
  let finished_restart = finished(ShutdownAction::Restart);

  // Row 1: Startup in progress (no coordinator state yet) -> prevent.
  assert!(should_prevent_exit(None, None, false, true));

  // Row 2: Startup recovery dialog active -> prevent regardless of code/work.
  assert!(should_prevent_exit(None, None, true, false));
  assert!(should_prevent_exit(
    Some(1),
    Some(&pending_recovery),
    true,
    true
  ));

  // Row 3: Borrowed server / no-resource startup, ordinary quit -> allow.
  assert!(!should_prevent_exit(
    None,
    Some(&finished_quit),
    false,
    false
  ));

  // Row 4: Startup failed before embedded backend, resources still draining -> prevent.
  assert!(should_prevent_exit(None, None, false, true));
  assert!(should_prevent_exit(
    Some(1),
    Some(&pending_startup),
    false,
    true
  ));

  // Row 5: Startup failed before embedded backend, all resources settled,
  // fatal dialog dismissed -> allow.
  assert!(!should_prevent_exit(Some(1), None, false, false));
  assert!(!should_prevent_exit(
    Some(1),
    Some(&finished_stop),
    false,
    false
  ));

  // Row 6: Finished(StopServer) (logger still open), ordinary exit -> prevent
  // so shutdown upgrades to Quit.
  assert!(should_prevent_exit(
    None,
    Some(&finished_stop),
    false,
    false
  ));

  // Row 7: Finished(Quit) committed (programmatic app.exit(0)) -> allow.
  assert!(!should_prevent_exit(
    Some(0),
    Some(&finished_quit),
    false,
    false
  ));

  // Row 8: Tauri restart exit code after Finished(Restart) -> never prevented.
  assert!(!should_prevent_exit(
    Some(tauri::RESTART_EXIT_CODE),
    Some(&finished_restart),
    false,
    false
  ));

  // Extra safety: RESTART_EXIT_CODE before Finished(Restart) MUST be prevented.
  assert!(should_prevent_exit(
    Some(tauri::RESTART_EXIT_CODE),
    Some(&finished_quit),
    false,
    false
  ));
  assert!(should_prevent_exit(
    Some(tauri::RESTART_EXIT_CODE),
    None,
    false,
    false
  ));
}

#[test]
fn exit_action_for_code_maps_restart_code_and_defaults_to_quit() {
  assert_eq!(
    exit_action_for_code(Some(tauri::RESTART_EXIT_CODE)),
    ShutdownAction::Restart
  );
  assert_eq!(exit_action_for_code(None), ShutdownAction::Quit);
  assert_eq!(exit_action_for_code(Some(0)), ShutdownAction::Quit);
  assert_eq!(exit_action_for_code(Some(1)), ShutdownAction::Quit);
}

/// Pre-C3 gate (3): close-prompt (`Ask` / `Minimize` / `Quit` + suppression
/// when `ShutdownIntent::is_requested()`) never duplicates shutdown or
/// bypasses `ShutdownIntent`.
#[test]
fn window_close_policy_reconciles_prompt_and_shutdown_intent() {
  assert_eq!(
    decide_window_close(CloseBehavior::Minimize, false),
    WindowCloseDecision::HideToTray
  );
  assert_eq!(
    decide_window_close(CloseBehavior::Ask, false),
    WindowCloseDecision::PromptUser
  );
  assert_eq!(
    decide_window_close(CloseBehavior::Quit, false),
    WindowCloseDecision::RequestQuit
  );

  // Once shutdown is requested, every behavior suppresses prompts and avoids
  // duplicating shutdown.
  for behavior in [
    CloseBehavior::Ask,
    CloseBehavior::Minimize,
    CloseBehavior::Quit,
  ] {
    assert_eq!(
      decide_window_close(behavior, true),
      WindowCloseDecision::SuppressPrompt
    );
  }
}

#[test]
fn shell_state_has_owned_work_and_effective_state_are_deterministic() {
  let state = empty_shell_state();

  // Before startup publishes, owned work is true and exit is prevented.
  assert!(state.has_owned_work());
  assert!(state.effective_shutdown_state().is_none());
  assert!(should_prevent_exit(
    None,
    state.effective_shutdown_state().as_ref(),
    false,
    state.has_owned_work()
  ));

  // Borrowed server has zero owned work; ordinary exit is still prevented
  // until exit action is committed, then allowed.
  state.backend.publish(BackendEntry::Borrowed {
    url: "http://127.0.0.1:8080/".to_string(),
  });
  assert!(!state.has_owned_work());
  assert!(state.effective_shutdown_state().is_none());
  assert!(should_prevent_exit(
    None,
    state.effective_shutdown_state().as_ref(),
    false,
    state.has_owned_work()
  ));

  state.shutdown_intent.request(ShutdownAction::Quit);
  assert!(state.shutdown_intent.commit_exit_action().is_some());
  assert!(!should_prevent_exit(
    Some(0),
    state.effective_shutdown_state().as_ref(),
    false,
    state.has_owned_work()
  ));
}

#[test]
fn settled_failed_startup_allows_fatal_exit_code_one() {
  let state = empty_shell_state();
  state
    .backend
    .publish(BackendEntry::Failed("port in use".to_string()));
  assert!(!state.has_owned_work());
  assert!(!should_prevent_exit(
    Some(1),
    state.effective_shutdown_state().as_ref(),
    false,
    state.has_owned_work()
  ));
}

#[test]
fn a_timed_out_close_prompt_can_be_reopened_immediately() {
  let open = Mutex::new(None);
  assert!(matches!(
    claim_close_prompt(&open),
    ClosePromptClaim::Granted
  ));
  assert!(matches!(
    claim_close_prompt(&open),
    ClosePromptClaim::Duplicate
  ));
  release_close_prompt(&open);
  assert!(
    matches!(claim_close_prompt(&open), ClosePromptClaim::Granted),
    "the next close click must not be ignored for the grace period"
  );
}

#[tokio::test]
async fn exit_executor_ignores_stop_server_holds_during_recovery_and_commits_borrowed_quit() {
  let intent = Arc::new(ShutdownIntent::new());
  let recovery = Arc::new(StartupRecoveryGate::new());
  let slot = Arc::new(BackendSlot::new());
  recovery.begin();

  let (geom_tx, mut geom_rx) = tokio::sync::oneshot::channel();
  let handle = tokio::spawn(run_desktop_exit_executor(
    Arc::clone(&intent),
    Arc::clone(&recovery),
    Arc::clone(&slot),
    move || {
      let _ = geom_tx.send(());
    },
  ));

  // StopServer must never trigger desktop exit or geometry capture.
  intent.request(ShutdownAction::StopServer);
  for _ in 0..4 {
    tokio::task::yield_now().await;
  }
  assert!(!handle.is_finished());
  assert!(geom_rx.try_recv().is_err());

  // Quit must hold while startup recovery is active.
  intent.request(ShutdownAction::Quit);
  for _ in 0..4 {
    tokio::task::yield_now().await;
  }
  assert!(!handle.is_finished());
  assert!(geom_rx.try_recv().is_err());

  // Ending recovery lets geometry capture run, then executor waits on BackendSlot.
  recovery.end();
  geom_rx
    .await
    .expect("geometry capture should run after recovery");
  for _ in 0..4 {
    tokio::task::yield_now().await;
  }
  assert!(!handle.is_finished());
  assert!(!intent.is_exit_committed());

  // Settling the backend slot as Borrowed commits Quit and finishes the executor.
  slot.publish(BackendEntry::Borrowed {
    url: "borrowed-server".to_string(),
  });
  let action = handle.await.expect("executor should complete");
  assert_eq!(action, Some(ShutdownAction::Quit));
  assert!(intent.is_exit_committed());
}

#[tokio::test]
async fn exit_executor_commits_restart_action_on_settled_stopped_entry() {
  let intent = Arc::new(ShutdownIntent::new());
  let recovery = Arc::new(StartupRecoveryGate::new());
  let slot = Arc::new(BackendSlot::new());
  slot.publish(BackendEntry::Stopped);

  let handle = tokio::spawn(run_desktop_exit_executor(
    Arc::clone(&intent),
    recovery,
    slot,
    || {},
  ));
  intent.request(ShutdownAction::Restart);

  let action = handle.await.expect("executor should complete");
  assert_eq!(action, Some(ShutdownAction::Restart));
  assert!(intent.is_exit_committed());
}

#[test]
fn normal_window_close_works_after_finished_stop_server() {
  let intent = ShutdownIntent::new();
  intent.request(ShutdownAction::StopServer);
  let exit_in_progress = intent.action().is_some_and(|a| a.is_exit_action());
  assert!(
    !exit_in_progress,
    "StopServer must not be treated as an in-flight application exit (M-02)"
  );
  assert_eq!(
    decide_window_close(CloseBehavior::Quit, exit_in_progress),
    WindowCloseDecision::RequestQuit
  );
  assert_eq!(
    decide_window_close(CloseBehavior::Ask, exit_in_progress),
    WindowCloseDecision::PromptUser
  );
  assert_eq!(
    decide_window_close(CloseBehavior::Minimize, exit_in_progress),
    WindowCloseDecision::HideToTray
  );
}

#[tokio::test]
async fn geometry_capture_before_exit_intent_precedes_saver_sealing() {
  let base = std::env::temp_dir().join(format!("rtwiki-geom-before-seal-{}", uuid::Uuid::new_v4()));
  let paths = RuntimePaths::from_base(&base, true);
  let logger = crate::core::logging::create_console_logger();
  let worker = Arc::new(
    crate::core::db::DbWorker::start(
      paths.database_path.clone(),
      paths.attachments_dir.clone(),
      logger,
    )
    .await
    .expect("start db worker"),
  );
  let saver = Arc::new(crate::geom::GeometrySaver::new());
  saver.attach(Arc::clone(&worker)).await;

  let final_geom = crate::geom::WindowState {
    x: 120,
    y: 80,
    width: 1280,
    height: 760,
    maximized: false,
  };
  // Recording geometry BEFORE sealing (M-01) must flush cleanly into SQLite.
  saver.record(final_geom.clone());
  let _ = saver.flush(std::time::Duration::from_secs(5)).await;

  let persisted = crate::geom::load(&worker).await;
  assert_eq!(persisted, Some(final_geom));

  let _ = worker.close(std::time::Duration::from_secs(5)).await;
  let _ = std::fs::remove_dir_all(&base);
}
