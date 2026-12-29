//! Authoritative close-request state machine, serialized native window ops,
//! and 3-command IPC surface (`P2-6`).

mod executor;
mod types;
mod window_ops;

pub(crate) use types::{
  effective_action_for, is_exit_active, CloseEffectiveAction, CloseHost, CloseRequestSnapshot,
  CloseRequestState, CloseResolutionStatus, CloseResolveAction, CloseTriggerSource,
  PendingCloseRequest, ResolveCloseOutcome, WindowOpOutcome, UNRESPONSIVE_HINT_THRESHOLD,
};
use types::{record_resolution, CloseExecutionMeta};

use super::state::ShellState;
use crate::core::shutdown_intent::ShutdownIntentSnapshot;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{AppHandle, Manager};
use tokio::sync::watch;

pub(crate) struct CloseRequestManager {
  state_tx: watch::Sender<CloseRequestState>,
  state_rx: watch::Receiver<CloseRequestState>,
  meta: Mutex<CloseExecutionMeta>,
  epoch: Instant,
  last_frontend_activity_ms: AtomicU64,
}

impl Default for CloseRequestManager {
  fn default() -> Self {
    Self::new()
  }
}

struct UnresponsiveDialogGuard {
  manager: Arc<CloseRequestManager>,
  armed: bool,
}

impl UnresponsiveDialogGuard {
  fn new(manager: Arc<CloseRequestManager>) -> Self {
    Self {
      manager,
      armed: true,
    }
  }

  fn disarm(&mut self) {
    self.armed = false;
  }
}

impl Drop for UnresponsiveDialogGuard {
  fn drop(&mut self) {
    if self.armed {
      self.manager.lock_meta().unresponsive_dialog_open = false;
    }
  }
}

impl CloseRequestManager {
  pub(crate) fn new() -> Self {
    let (state_tx, state_rx) = watch::channel(CloseRequestState::default());
    Self {
      state_tx,
      state_rx,
      meta: Mutex::new(CloseExecutionMeta::default()),
      epoch: Instant::now(),
      last_frontend_activity_ms: AtomicU64::new(0),
    }
  }

  fn lock_meta(&self) -> std::sync::MutexGuard<'_, CloseExecutionMeta> {
    self
      .meta
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn elapsed_ms(&self, instant: Instant) -> u64 {
    instant
      .saturating_duration_since(self.epoch)
      .as_millis()
      .min(u64::MAX as u128) as u64
  }

  pub(crate) fn stamp_frontend_activity(&self) -> u64 {
    let ms = self.elapsed_ms(Instant::now());
    self.last_frontend_activity_ms.store(ms, Ordering::Release);
    ms
  }

  #[cfg(test)]
  pub(crate) fn last_frontend_activity_ms(&self) -> u64 {
    self.last_frontend_activity_ms.load(Ordering::Acquire)
  }

  #[cfg(test)]
  pub(crate) fn set_pending_since_for_test(&self, since: Option<Instant>) {
    self.lock_meta().pending_since = since;
  }

  #[cfg(test)]
  pub(crate) fn is_meta_locked_for_test(&self) -> bool {
    self.meta.try_lock().is_err()
  }

  pub(crate) fn snapshot_with_shutdown(
    &self,
    snap: ShutdownIntentSnapshot,
  ) -> CloseRequestSnapshot {
    let state = self.state_rx.borrow().clone();
    CloseRequestSnapshot {
      pending: state.pending,
      resolving: state.resolving,
      last_request_id: state.last_request_id,
      snapshot_version: state.snapshot_version,
      last_resolution: state.last_resolution,
      shutdown_action: snap.action,
      shutdown_fatal: snap.fatal,
      shutdown_sequence: snap.sequence,
    }
  }

  pub(crate) fn get_state_with_host<H: CloseHost>(&self, host: &H) -> CloseRequestSnapshot {
    self.stamp_frontend_activity();
    self.snapshot_with_shutdown(host.shutdown_snapshot())
  }

  pub(crate) fn trigger_native_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
    source: CloseTriggerSource,
  ) {
    if is_exit_active(&host.shutdown_snapshot()) {
      return;
    }
    let behavior = host.close_behavior();
    let now = Instant::now();
    let (should_emit, should_reveal, open_dialog_for) = {
      let mut meta = self.lock_meta();
      let mut emit = false;
      let mut reveal = false;
      let mut dialog_req = None;
      self.state_tx.send_if_modified(|state| {
        let was_pending = state.pending.is_some();
        match state.pending.as_mut() {
          Some(p) => {
            if !p.sources.contains(&source) {
              p.sources.push(source);
            }
            p.effective_action = effective_action_for(&p.sources, behavior);
            p.revision = p.revision.saturating_add(1);
            reveal = matches!(
              p.effective_action,
              CloseEffectiveAction::Ask | CloseEffectiveAction::Quit
            ) || source == CloseTriggerSource::TrayQuit;
            if state.resolving {
              if reveal {
                Self::queue_show_locked(&mut meta, state);
              }
            } else {
              emit = true;
              let stale_activity = meta.pending_since.is_some_and(|since| {
                now.saturating_duration_since(since) >= UNRESPONSIVE_HINT_THRESHOLD
                  && self.last_frontend_activity_ms.load(Ordering::Acquire)
                    <= self.elapsed_ms(since)
              });
              if was_pending && stale_activity && !meta.unresponsive_dialog_open {
                meta.unresponsive_dialog_open = true;
                dialog_req = Some(p.request_id);
              }
            }
          }
          None => {
            state.last_request_id = state.last_request_id.saturating_add(1);
            let sources = vec![source];
            let effective_action = effective_action_for(&sources, behavior);
            reveal = matches!(
              effective_action,
              CloseEffectiveAction::Ask | CloseEffectiveAction::Quit
            ) || source == CloseTriggerSource::TrayQuit;
            state.pending = Some(PendingCloseRequest {
              request_id: state.last_request_id,
              revision: 1,
              sources,
              effective_action,
            });
            meta.pending_since = Some(now);
            if state.resolving {
              if reveal {
                Self::queue_show_locked(&mut meta, state);
              }
            } else {
              emit = true;
            }
          }
        }
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      (
        emit,
        reveal && !self.state_rx.borrow().resolving,
        dialog_req,
      )
    };
    if should_reveal {
      let _ = self.request_show_main_with_host(host);
    }
    let emit_ok = if should_emit {
      host.emit_close_request()
    } else {
      true
    };
    let dialog_req = open_dialog_for.or_else(|| {
      if !emit_ok && !is_exit_active(&host.shutdown_snapshot()) {
        let mut meta = self.lock_meta();
        let state = self.state_rx.borrow();
        if !state.resolving && !meta.unresponsive_dialog_open {
          if let Some(p) = state.pending.as_ref() {
            meta.unresponsive_dialog_open = true;
            return Some(p.request_id);
          }
        }
      }
      None
    });
    if let Some(req_id) = dialog_req {
      let manager = Arc::clone(self);
      let cb_host = host.clone();
      let mut open_guard = UnresponsiveDialogGuard::new(Arc::clone(self));
      host.show_unresponsive_dialog(
        req_id,
        Box::new(move |quit_without_saving| {
          open_guard.disarm();
          manager.handle_unresponsive_dialog_result(&cb_host, req_id, quit_without_saving);
        }),
      );
    }
  }

  pub(crate) fn handle_unresponsive_dialog_result<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
    request_id: u64,
    quit_without_saving: bool,
  ) {
    let snap = host.shutdown_snapshot();
    enum Action {
      Noop,
      Wait,
      Quit { rev: u64 },
    }
    let action = {
      let mut meta = self.lock_meta();
      meta.unresponsive_dialog_open = false;
      let state = self.state_rx.borrow();
      match state
        .pending
        .as_ref()
        .filter(|p| p.request_id == request_id)
      {
        Some(p) if !is_exit_active(&snap) => {
          if quit_without_saving {
            Action::Quit { rev: p.revision }
          } else {
            meta.pending_since = Some(Instant::now());
            Action::Wait
          }
        }
        _ => Action::Noop,
      }
    };
    match action {
      Action::Noop => {}
      Action::Wait => {
        let _ = host.emit_close_request();
      }
      Action::Quit { rev } => {
        let res = host.quit_with_result();
        let status = if res.accepted {
          CloseResolutionStatus::Accepted
        } else {
          CloseResolutionStatus::Superseded
        };
        {
          let mut meta = self.lock_meta();
          self.state_tx.send_if_modified(|state| {
            if state.resolving {
              return false;
            }
            if state.pending.as_ref().map(|p| p.request_id) == Some(request_id) {
              state.pending = None;
              meta.pending_since = None;
            }
            record_resolution(state, request_id, rev, CloseResolveAction::Quit, status);
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            true
          });
        }
        let _ = host.emit_close_request();
      }
    }
  }

  pub(crate) fn begin_stop_server_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
  ) -> Result<CloseRequestSnapshot, String> {
    let snap = host.shutdown_snapshot();
    if snap.action.is_some() || is_exit_active(&snap) {
      return Err("A shutdown action is already in progress".to_string());
    }
    if !host.is_owned_running_backend() {
      return Err("This server was started elsewhere and cannot be stopped here".to_string());
    }
    self.stamp_frontend_activity();
    let behavior = host.close_behavior();
    let should_emit = {
      let mut meta = self.lock_meta();
      let mut emit = false;
      self.state_tx.send_if_modified(|state| {
        match state.pending.as_mut() {
          Some(p) => {
            if !p.sources.contains(&CloseTriggerSource::StopServer) {
              p.sources.push(CloseTriggerSource::StopServer);
            }
            p.effective_action = effective_action_for(&p.sources, behavior);
            p.revision = p.revision.saturating_add(1);
          }
          None => {
            state.last_request_id = state.last_request_id.saturating_add(1);
            state.pending = Some(PendingCloseRequest {
              request_id: state.last_request_id,
              revision: 1,
              sources: vec![CloseTriggerSource::StopServer],
              effective_action: CloseEffectiveAction::StopServer,
            });
            meta.pending_since = Some(Instant::now());
          }
        }
        emit = !state.resolving;
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      emit
    };
    if should_emit {
      let _ = host.emit_close_request();
    }
    Ok(self.snapshot_with_shutdown(host.shutdown_snapshot()))
  }
}

#[tauri::command]
pub(crate) fn get_close_request_state(app: AppHandle) -> Result<CloseRequestSnapshot, String> {
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  Ok(state.close_request.get_state_with_host(&app))
}

#[tauri::command]
pub(crate) fn begin_close_request(
  app: AppHandle,
  source: CloseTriggerSource,
) -> Result<CloseRequestSnapshot, String> {
  if source != CloseTriggerSource::StopServer {
    return Err("Only stop-server can be initiated via begin_close_request".to_string());
  }
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  state.close_request.begin_stop_server_with_host(&app)
}

#[tauri::command]
pub(crate) async fn resolve_close_request(
  app: AppHandle,
  request_id: u64,
  revision: u64,
  action: CloseResolveAction,
  remember_choice: Option<bool>,
) -> Result<ResolveCloseOutcome, String> {
  let manager = {
    let state = app
      .try_state::<ShellState>()
      .ok_or_else(|| "Shell state unavailable".to_string())?;
    Arc::clone(&state.close_request)
  };
  manager
    .resolve_with_host(app, request_id, revision, action, remember_choice)
    .await
}

#[cfg(test)]
mod tests;
