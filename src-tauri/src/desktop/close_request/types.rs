//! Core types, shutdown-escalation predicates, post-shutdown follow-up
//! classification, and Tauri host adapter for [`super::CloseRequestManager`].

use super::super::lifecycle::{quit_app_with_result, CLOSE_REQUEST_EVENT};
use super::super::settings::CloseBehavior;
use super::super::state::{backend_entry, BackendEntry, ShellState};
use super::super::window::{cached_close_behavior, hide_main, show_main, store_close_behavior};
use crate::core::shutdown_intent::{
  LifecycleCause, ShutdownAction, ShutdownIntentSnapshot, ShutdownRequestResult,
};
use crate::features::settings::service as settings_service;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{
  DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

pub(crate) const UNRESPONSIVE_HINT_THRESHOLD: Duration = Duration::from_secs(3);
const QUIT_WITHOUT_SAVING_LABEL: &str = "Quit without saving";
const WAIT_LABEL: &str = "Wait";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CloseTriggerSource {
  WindowClose,
  TrayQuit,
  StopServer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CloseEffectiveAction {
  Ask,
  Minimize,
  Quit,
  StopServer,
}

impl CloseEffectiveAction {
  fn priority(self) -> u8 {
    match self {
      Self::Ask => 0,
      Self::Minimize => 1,
      Self::StopServer => 2,
      Self::Quit => 3,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CloseResolveAction {
  Quit,
  Minimize,
  StopServer,
  Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CloseResolutionStatus {
  Accepted,
  Cancelled,
  Failed,
  Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingCloseRequest {
  pub(crate) request_id: u64,
  pub(crate) revision: u64,
  pub(crate) sources: Vec<CloseTriggerSource>,
  pub(crate) effective_action: CloseEffectiveAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloseResolutionRecord {
  pub(crate) request_id: u64,
  pub(crate) revision: u64,
  pub(crate) action: CloseResolveAction,
  pub(crate) status: CloseResolutionStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CloseRequestState {
  pub(crate) pending: Option<PendingCloseRequest>,
  pub(crate) resolving: bool,
  pub(crate) last_request_id: u64,
  pub(crate) snapshot_version: u64,
  pub(crate) last_resolution: Option<CloseResolutionRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloseRequestSnapshot {
  pub(crate) pending: Option<PendingCloseRequest>,
  pub(crate) resolving: bool,
  pub(crate) last_request_id: u64,
  pub(crate) snapshot_version: u64,
  pub(crate) last_resolution: Option<CloseResolutionRecord>,
  pub(crate) shutdown_action: Option<ShutdownAction>,
  pub(crate) shutdown_fatal: bool,
  pub(crate) shutdown_sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ResolveCloseStatus {
  Accepted,
  Stale,
  Busy,
  Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResolveCloseOutcome {
  pub(crate) status: ResolveCloseStatus,
  pub(crate) snapshot: CloseRequestSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowOpOutcome {
  Completed,
  Queued,
  SkippedExitActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingWindowOp {
  Show,
  Hide { followup: Option<(u64, u64)> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PostShutdownNativeAction {
  None,
  QuitFollowup { request_id: u64, revision: u64 },
  HideFollowup { request_id: u64, revision: u64 },
}

#[derive(Default)]
pub(super) struct CloseExecutionMeta {
  pub(super) pending_since: Option<Instant>,
  pub(super) pending_window_op: Option<PendingWindowOp>,
  pub(super) unresponsive_dialog_open: bool,
}

pub(crate) fn is_exit_active(snap: &ShutdownIntentSnapshot) -> bool {
  snap.fatal || snap.exit_committed || snap.action.is_some_and(ShutdownAction::is_exit_action)
}

pub(crate) fn can_commit(action: CloseResolveAction, snap: &ShutdownIntentSnapshot) -> bool {
  match action {
    CloseResolveAction::Quit => !is_exit_active(snap),
    CloseResolveAction::StopServer => !is_exit_active(snap) && snap.action.is_none(),
    CloseResolveAction::Minimize => !is_exit_active(snap),
    CloseResolveAction::Cancel => true,
  }
}

pub(crate) fn effective_action_for(
  sources: &[CloseTriggerSource],
  behavior: CloseBehavior,
) -> CloseEffectiveAction {
  sources
    .iter()
    .map(|src| match src {
      CloseTriggerSource::TrayQuit => CloseEffectiveAction::Quit,
      CloseTriggerSource::StopServer => CloseEffectiveAction::StopServer,
      CloseTriggerSource::WindowClose => match behavior {
        CloseBehavior::Ask => CloseEffectiveAction::Ask,
        CloseBehavior::Minimize => CloseEffectiveAction::Minimize,
        CloseBehavior::Quit => CloseEffectiveAction::Quit,
      },
    })
    .max_by_key(|action| action.priority())
    .unwrap_or(CloseEffectiveAction::Ask)
}

fn resolution_action_for_effective(action: CloseEffectiveAction) -> CloseResolveAction {
  match action {
    CloseEffectiveAction::Quit | CloseEffectiveAction::Ask => CloseResolveAction::Quit,
    CloseEffectiveAction::Minimize => CloseResolveAction::Minimize,
    CloseEffectiveAction::StopServer => CloseResolveAction::StopServer,
  }
}

pub(super) fn record_resolution(
  state: &mut CloseRequestState,
  request_id: u64,
  revision: u64,
  action: CloseResolveAction,
  status: CloseResolutionStatus,
) {
  state.last_resolution = Some(CloseResolutionRecord {
    request_id,
    revision,
    action,
    status,
  });
}

pub(super) fn take_post_shutdown_followup_locked(
  meta: &mut CloseExecutionMeta,
  state: &mut CloseRequestState,
  snap: &ShutdownIntentSnapshot,
  caller_owns_resolving: bool,
) -> PostShutdownNativeAction {
  if is_exit_active(snap) {
    if let Some(p) = state.pending.take() {
      meta.pending_since = None;
      record_resolution(
        state,
        p.request_id,
        p.revision,
        resolution_action_for_effective(p.effective_action),
        CloseResolutionStatus::Superseded,
      );
    }
    if matches!(meta.pending_window_op, Some(PendingWindowOp::Hide { .. })) {
      if let Some(PendingWindowOp::Hide {
        followup: Some((req_id, rev)),
      }) = meta.pending_window_op.take()
      {
        record_resolution(
          state,
          req_id,
          rev,
          CloseResolveAction::Minimize,
          CloseResolutionStatus::Superseded,
        );
      }
    }
    return PostShutdownNativeAction::None;
  }
  if snap.action == Some(ShutdownAction::StopServer) {
    let Some(followup) = state.pending.take() else {
      return PostShutdownNativeAction::None;
    };
    meta.pending_since = None;
    return match followup.effective_action {
      CloseEffectiveAction::StopServer => {
        record_resolution(
          state,
          followup.request_id,
          followup.revision,
          CloseResolveAction::StopServer,
          CloseResolutionStatus::Superseded,
        );
        PostShutdownNativeAction::None
      }
      CloseEffectiveAction::Quit | CloseEffectiveAction::Ask => {
        PostShutdownNativeAction::QuitFollowup {
          request_id: followup.request_id,
          revision: followup.revision,
        }
      }
      CloseEffectiveAction::Minimize => {
        if caller_owns_resolving {
          match meta.pending_window_op {
            None => {
              meta.pending_window_op = Some(PendingWindowOp::Hide {
                followup: Some((followup.request_id, followup.revision)),
              });
            }
            Some(PendingWindowOp::Show) => {
              record_resolution(
                state,
                followup.request_id,
                followup.revision,
                CloseResolveAction::Minimize,
                CloseResolutionStatus::Superseded,
              );
            }
            Some(PendingWindowOp::Hide { followup: prev }) => {
              if let Some((prev_id, prev_rev)) = prev {
                record_resolution(
                  state,
                  prev_id,
                  prev_rev,
                  CloseResolveAction::Minimize,
                  CloseResolutionStatus::Superseded,
                );
              }
              meta.pending_window_op = Some(PendingWindowOp::Hide {
                followup: Some((followup.request_id, followup.revision)),
              });
            }
          }
          PostShutdownNativeAction::None
        } else {
          PostShutdownNativeAction::HideFollowup {
            request_id: followup.request_id,
            revision: followup.revision,
          }
        }
      }
    };
  }
  PostShutdownNativeAction::None
}

pub(crate) trait CloseHost: Clone + Send + Sync + 'static {
  fn shutdown_snapshot(&self) -> ShutdownIntentSnapshot;
  fn close_behavior(&self) -> CloseBehavior;
  fn is_owned_running_backend(&self) -> bool;
  fn emit_close_request(&self) -> bool;
  fn show_main(&self) -> Result<(), String>;
  fn hide_main(&self) -> Result<(), String>;
  fn mark_window_revealed(&self);
  fn quit_with_result(&self) -> ShutdownRequestResult;
  fn stop_server_with_result(&self) -> ShutdownRequestResult;
  fn persist_close_behavior(
    &self,
    behavior: CloseBehavior,
  ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
  fn show_unresponsive_dialog(
    &self,
    request_id: u64,
    on_result: Box<dyn FnOnce(bool) + Send + 'static>,
  );
}

impl CloseHost for AppHandle {
  fn shutdown_snapshot(&self) -> ShutdownIntentSnapshot {
    self
      .try_state::<ShellState>()
      .map(|s| s.shutdown_intent.snapshot())
      .unwrap_or(ShutdownIntentSnapshot {
        action: None,
        initiating_cause: None,
        sequence: 0,
        exit_committed: false,
        fatal: false,
      })
  }

  fn close_behavior(&self) -> CloseBehavior {
    cached_close_behavior(self)
  }

  fn is_owned_running_backend(&self) -> bool {
    matches!(backend_entry(self), Some(BackendEntry::Running(_)))
  }

  fn emit_close_request(&self) -> bool {
    self.emit(CLOSE_REQUEST_EVENT, ()).is_ok()
  }

  fn show_main(&self) -> Result<(), String> {
    show_main(self)
  }

  fn hide_main(&self) -> Result<(), String> {
    hide_main(self)
  }

  fn mark_window_revealed(&self) {
    if let Some(state) = self.try_state::<ShellState>() {
      state.window_revealed.store(true, Ordering::Release);
    }
  }

  fn quit_with_result(&self) -> ShutdownRequestResult {
    quit_app_with_result(self)
  }

  fn stop_server_with_result(&self) -> ShutdownRequestResult {
    let Some(state) = self.try_state::<ShellState>() else {
      return ShutdownRequestResult {
        snapshot: self.shutdown_snapshot(),
        accepted: false,
        upgraded: false,
      };
    };
    state
      .shutdown_intent
      .request_with_cause_result(ShutdownAction::StopServer, LifecycleCause::UserStop)
  }

  fn persist_close_behavior(
    &self,
    behavior: CloseBehavior,
  ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
    let app = self.clone();
    Box::pin(async move {
      let Some(BackendEntry::Running(backend)) = backend_entry(&app) else {
        return Err(
          "Cannot save close preference while connected to a server started elsewhere".to_string(),
        );
      };
      settings_service::merge_desktop_settings(
        &backend.database(),
        Some(behavior.as_str().to_string()),
        Some(true),
      )
      .await
      .map_err(|err| err.to_string())?;
      store_close_behavior(&app, behavior);
      Ok(())
    })
  }

  fn show_unresponsive_dialog(
    &self,
    _request_id: u64,
    on_result: Box<dyn FnOnce(bool) + Send + 'static>,
  ) {
    let app = self.clone();
    let res = self.run_on_main_thread(move || {
      app
        .dialog()
        .message(
          "RTWiki has not responded to the close request yet. You can keep waiting for it to save, or quit immediately without saving.",
        )
        .title("RTWiki")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
          QUIT_WITHOUT_SAVING_LABEL.to_string(),
          WAIT_LABEL.to_string(),
        ))
        .show_with_result(move |result| {
          let quit = match result {
            MessageDialogResult::Ok => true,
            MessageDialogResult::Custom(label) => label == QUIT_WITHOUT_SAVING_LABEL,
            _ => false,
          };
          on_result(quit);
        });
    });
    if let Err(err) = res {
      log::warn!("Failed to dispatch unresponsive-close dialog: {err}");
    }
  }
}
