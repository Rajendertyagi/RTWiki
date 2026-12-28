use super::lifecycle::quit_app;
use super::state::{BackendEntry, ShellState, StartupRecoveryKind, StartupRecoveryPayload};
use super::window::main_window;
use crate::features::backup::restore_service::{
  admission_restore_ready, completed_restore_status, inspect_control_ledger,
  read_restore_status_bounded, ControlLedgerRead, JournalWorkerState, RestoreOperationWireStatus,
  RestoreStage, RestoreStatusRead,
};
use crate::shell::backend::LISTENER_DRAIN_TIMEOUT;
use crate::shell::browser_mode::loopback_url;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub(crate) fn quit_application(app: AppHandle) {
  quit_app(&app);
}

#[tauri::command]
pub(crate) fn get_startup_recovery_status(app: AppHandle) -> Option<StartupRecoveryPayload> {
  let state = app.try_state::<ShellState>()?;
  state
    .startup_recovery_payload
    .lock()
    .ok()
    .and_then(|payload| payload.clone())
}

#[tauri::command]
pub(crate) async fn get_restore_status(
  app: AppHandle,
  operation_id: Option<String>,
) -> RestoreStatusRead {
  let Some(state) = app.try_state::<ShellState>() else {
    return RestoreStatusRead::Unavailable {
      detail: "Shell state unavailable".to_string(),
    };
  };
  restore_status_for_state(state.inner(), operation_id).await
}

pub(crate) async fn restore_status_for_state(
  state: &ShellState,
  operation_id: Option<String>,
) -> RestoreStatusRead {
  if matches!(state.backend.try_get(), Some(BackendEntry::Borrowed { .. })) {
    return RestoreStatusRead::Unavailable {
      detail: "Backend is owned by another RTWiki instance".to_string(),
    };
  }

  let data_dir = state.paths.data_dir.clone();
  let fallback_terminal = state
    .last_terminal_restore
    .lock()
    .ok()
    .and_then(|latched| latched.clone());

  let readiness = RestoreReadiness {
    data_dir: data_dir.clone(),
    startup_recovery: state.startup_recovery.clone(),
    startup_recovery_payload: state.startup_recovery_payload.clone(),
    backend: state.backend.clone(),
    shutdown_intent: state.shutdown_intent.clone(),
  };

  read_restore_status_bounded(
    &data_dir,
    operation_id.as_deref(),
    move || readiness.is_ready(),
    fallback_terminal,
  )
  .await
}

struct RestoreReadiness {
  data_dir: std::path::PathBuf,
  startup_recovery: std::sync::Arc<crate::shell::lifecycle::StartupRecoveryGate>,
  startup_recovery_payload: std::sync::Arc<std::sync::Mutex<Option<StartupRecoveryPayload>>>,
  backend: std::sync::Arc<super::state::BackendSlot>,
  shutdown_intent: std::sync::Arc<crate::core::shutdown_intent::ShutdownIntent>,
}

impl RestoreReadiness {
  fn is_ready(&self) -> bool {
    if self.startup_recovery.is_active() {
      return false;
    }
    if self
      .startup_recovery_payload
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
      .is_some()
    {
      return false;
    }
    let Some(BackendEntry::Running(backend)) = self.backend.try_get() else {
      return false;
    };
    if matches!(
      backend.shutdown_state(),
      crate::shell::lifecycle::ShutdownState::Finished(..)
    ) {
      return false;
    }
    admission_restore_ready(
      &self.data_dir,
      &backend.database(),
      self.shutdown_intent.is_requested(),
    )
  }
}

pub(crate) fn startup_recovery_payload_from_error(
  error: &crate::shell::backend::BackendError,
  data_dir: &std::path::Path,
) -> StartupRecoveryPayload {
  let detail = error.to_string();
  let lower = detail.to_ascii_lowercase();
  let kind = match error {
    crate::shell::backend::BackendError::InterruptedRestore(_) => {
      if lower.contains("needs recovery") || lower.contains("recovery required") {
        StartupRecoveryKind::NeedsRecovery
      } else if lower.contains("corrupt")
        || lower.contains("integrity")
        || lower.contains("not a sqlite database")
        || lower.contains("malformed")
        || lower.contains("unreadable")
      {
        StartupRecoveryKind::CorruptDatabase
      } else {
        StartupRecoveryKind::InterruptedRestore
      }
    }
    crate::shell::backend::BackendError::Database(_) => {
      if lower.contains("corrupt")
        || lower.contains("integrity")
        || lower.contains("not a sqlite database")
        || lower.contains("malformed")
        || lower.contains("unreadable")
      {
        StartupRecoveryKind::CorruptDatabase
      } else {
        StartupRecoveryKind::StartupFailed
      }
    }
    _ => StartupRecoveryKind::StartupFailed,
  };
  let preserved_filename = if matches!(
    error,
    crate::shell::backend::BackendError::InterruptedRestore(_)
  ) {
    match inspect_control_ledger(data_dir) {
      ControlLedgerRead::Ready(snapshot) => snapshot
        .newest_unresolved()
        .and_then(|record| record.preserved_filename.clone()),
      _ => None,
    }
  } else {
    None
  };
  StartupRecoveryPayload {
    kind,
    detail,
    data_dir: data_dir.display().to_string(),
    preserved_filename,
  }
}

fn is_stop_server_terminal_restore(operation: &RestoreOperationWireStatus) -> bool {
  match operation.stage {
    RestoreStage::Succeeded | RestoreStage::NeedsRecovery => true,
    RestoreStage::Failed => !matches!(
      operation.worker_state,
      JournalWorkerState::Open | JournalWorkerState::Reopened
    ),
    _ => false,
  }
}

pub(crate) fn latch_last_terminal_restore_with<F>(
  state: &ShellState,
  action: crate::core::shutdown_intent::ShutdownAction,
  lookup: F,
) where
  F: FnOnce(&str) -> Option<RestoreOperationWireStatus>,
{
  if action != crate::core::shutdown_intent::ShutdownAction::StopServer {
    return;
  }
  let Some(operation_id) = state.shutdown_intent.stop_server_operation_id() else {
    return;
  };
  if let Some(operation) = lookup(&operation_id).filter(is_stop_server_terminal_restore) {
    let mut latched = state
      .last_terminal_restore
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *latched = Some(operation);
  }
}

pub(crate) fn latch_last_terminal_restore(
  app: &AppHandle,
  action: crate::core::shutdown_intent::ShutdownAction,
) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  latch_last_terminal_restore_with(state.inner(), action, completed_restore_status);
}

/// Restarts the backend this shell owns on a new port. The frontend calls this
/// directly instead of writing a flag file. Guarded two ways: the port must be
/// a valid user port, and the shell must actually own the current server (a
/// borrowed server cannot be restarted). The capability system restricts this
/// command to the app's own loopback origin, so no window parameter is needed.
///
/// Embedded mode rebinds the Axum listener in place (no process restart, the
/// database stays open) and navigates the window to the new origin. On failure
/// the old port is rebound and the error says where RTWiki is still reachable.
#[tauri::command]
pub(crate) async fn restart_server(app: AppHandle, port: u16) -> Result<(), String> {
  log::info!("restart_server invoked for port {port}");
  if !(1024..=65535).contains(&port) {
    return Err("Port must be between 1024 and 65535".to_string());
  }
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  if state.startup_recovery.is_active() {
    return Err("RTWiki is still recovering from a startup failure".to_string());
  }
  if state
    .startup_recovery_payload
    .lock()
    .ok()
    .is_some_and(|payload| payload.is_some())
  {
    return Err("RTWiki is waiting for startup recovery; restart is unavailable".to_string());
  }
  // The startup slot is a condvar wait of up to 10 s: park a blocking thread
  // instead of an async worker. The listener restart below stays async.
  let slot = Arc::clone(&state.backend);
  let entry = tokio::task::spawn_blocking(move || slot.wait(Duration::from_secs(10)))
    .await
    .map_err(|err| format!("The backend startup wait failed: {err}"))?
    .ok_or_else(|| "The RTWiki server is still starting".to_string())?;
  if matches!(
    entry,
    BackendEntry::FailedCoordinatorOwned { .. } | BackendEntry::FailedUnsettled { .. }
  ) {
    return Err("The RTWiki server is not in a restartable state".to_string());
  }
  match entry {
    BackendEntry::Running(backend) => {
      let publish_app = app.clone();
      let handoff_app = app.clone();
      let shutdown_intent = backend.shutdown_intent();
      backend
        .restart_on_port_with_handoff(
          port,
          LISTENER_DRAIN_TIMEOUT,
          move |bound| {
            if let Some(state) = publish_app.try_state::<ShellState>() {
              if let Ok(mut guard) = state.port.lock() {
                *guard = bound;
              }
              if let Ok(mut payload) = state.startup_recovery_payload.lock() {
                *payload = None;
              }
              if let Ok(mut latched) = state.last_terminal_restore.lock() {
                *latched = None;
              }
            }
          },
          move |bound| async move {
            // Navigate the WebView while still holding the backend's restart
            // mutex so no concurrent restart or shutdown can interleave. If
            // the window is missing or navigation fails (and shutdown is not
            // underway), surface the native recovery dialog and return an
            // honest error rather than Ok.
            let nav_shutdown = Arc::clone(&shutdown_intent);
            handoff_restarted_window(
              bound,
              main_window(&handoff_app),
              &shutdown_intent,
              |window, url| async move {
                super::navigation::navigate_with_retry(&window, &url, 3, &nav_shutdown).await
              },
              |port, err| {
                super::navigation::show_navigation_failed_dialog(&handoff_app, port, err);
              },
            )
            .await
          },
        )
        .await
        .map_err(|err| err.to_string())
    }
    BackendEntry::Borrowed { .. } => {
      Err("This server was started elsewhere and cannot be restarted here".to_string())
    }
    BackendEntry::FailedSettled(message)
    | BackendEntry::FailedCoordinatorOwned { message, .. }
    | BackendEntry::FailedUnsettled { message, .. } => {
      Err(format!("The RTWiki server is not running: {message}"))
    }
    BackendEntry::Stopped => Err("The RTWiki server is not running".to_string()),
  }
}

async fn handoff_restarted_window<W, N, Fut, R>(
  bound: u16,
  window: Option<W>,
  shutdown_intent: &crate::core::shutdown_intent::ShutdownIntent,
  navigate: N,
  on_recovery: R,
) -> Result<(), crate::shell::backend::BackendError>
where
  N: FnOnce(W, tauri::Url) -> Fut,
  Fut: std::future::Future<Output = Result<(), String>>,
  R: FnOnce(u16, &str),
{
  let url: tauri::Url = loopback_url(bound).parse().map_err(|err| {
    crate::shell::backend::BackendError::Message(format!(
      "RTWiki is now listening on port {bound}, but its URL is invalid ({err}). Reopen RTWiki."
    ))
  })?;
  let Some(window) = window else {
    if shutdown_intent.is_requested() {
      return Err(crate::shell::backend::BackendError::Message(
        "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
      ));
    }
    let err = "main window is unavailable";
    on_recovery(bound, err);
    return Err(crate::shell::backend::BackendError::Message(format!(
      "RTWiki is now listening on port {bound}, but the window could not be reloaded ({err})."
    )));
  };
  if let Err(err) = navigate(window, url).await {
    if !shutdown_intent.is_requested() {
      on_recovery(bound, &err);
    }
    return Err(crate::shell::backend::BackendError::Message(format!(
      "RTWiki is now listening on port {bound}, but the window could not be reloaded ({err})."
    )));
  }
  Ok(())
}

#[cfg(test)]
mod tests;
