//! Single-flight close-request resolution executor and panic-safe RAII guard
//! (`P2-6` Part 5: Phases 1, 2a, 2b, 2c, and 3).

use super::types::{
  can_commit, is_exit_active, record_resolution, take_post_shutdown_followup_locked,
  CloseEffectiveAction, CloseHost, CloseResolutionStatus, CloseResolveAction, CloseTriggerSource,
  PendingCloseRequest, PostShutdownNativeAction, ResolveCloseOutcome, ResolveCloseStatus,
};
use super::CloseRequestManager;
use crate::desktop::settings::CloseBehavior;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::oneshot;

struct ExecutorOwnershipGuard<H: CloseHost> {
  manager: Arc<CloseRequestManager>,
  host: H,
  request_id: u64,
  revision: u64,
  action: CloseResolveAction,
  committed_pending: Option<PendingCloseRequest>,
  primary_finalized: bool,
  armed: bool,
}

impl<H: CloseHost> ExecutorOwnershipGuard<H> {
  fn new(
    manager: Arc<CloseRequestManager>,
    host: H,
    request_id: u64,
    revision: u64,
    action: CloseResolveAction,
  ) -> Self {
    Self {
      manager,
      host,
      request_id,
      revision,
      action,
      committed_pending: None,
      primary_finalized: false,
      armed: true,
    }
  }

  fn mark_committed(&mut self, pending: Option<PendingCloseRequest>) {
    self.committed_pending = pending;
  }

  fn mark_finalized(&mut self) {
    self.primary_finalized = true;
  }

  fn disarm(&mut self) {
    self.armed = false;
  }
}

impl<H: CloseHost> Drop for ExecutorOwnershipGuard<H> {
  fn drop(&mut self) {
    if !self.armed {
      return;
    }
    let Ok(snap) = std::panic::catch_unwind(AssertUnwindSafe(|| self.host.shutdown_snapshot()))
    else {
      log::error!(
        "shutdown_snapshot panicked during ExecutorOwnershipGuard::drop for request {}",
        self.request_id
      );
      let mut meta = self.manager.lock_meta();
      meta.shutdown_recheck_needed = false;
      self.manager.state_tx.send_if_modified(|state| {
        if !self.primary_finalized {
          record_resolution(
            state,
            self.request_id,
            self.revision,
            self.action,
            CloseResolutionStatus::Failed,
          );
        }
        state.resolving = false;
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      return;
    };
    let post = {
      let mut meta = self.manager.lock_meta();
      let mut post_action = PostShutdownNativeAction::None;
      self.manager.state_tx.send_if_modified(|state| {
        if !self.primary_finalized {
          let status = if is_exit_active(&snap) {
            CloseResolutionStatus::Superseded
          } else {
            CloseResolutionStatus::Failed
          };
          record_resolution(state, self.request_id, self.revision, self.action, status);
          if state.pending.is_none() && !is_exit_active(&snap) && snap.action.is_none() {
            if let Some(mut restored) = self.committed_pending.take() {
              restored.revision = restored.revision.saturating_add(1);
              state.pending = Some(restored);
              meta.pending_since = Some(Instant::now());
            }
          }
        }
        post_action = take_post_shutdown_followup_locked(&mut meta, state, &snap);
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      post_action
    };
    self.manager.execute_post_shutdown_action(&self.host, post);
    self
      .manager
      .drain_pending_window_ops_and_release_resolving_with_host(&self.host);
  }
}

impl CloseRequestManager {
  pub(crate) async fn resolve_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: H,
    request_id: u64,
    revision: u64,
    action: CloseResolveAction,
    remember_choice: Option<bool>,
  ) -> Result<ResolveCloseOutcome, String> {
    let rx = self.start_resolve_with_host(host, request_id, revision, action, remember_choice)?;
    rx.await
      .map_err(|_| "Close request executor terminated unexpectedly".to_string())?
  }

  pub(crate) fn start_resolve_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: H,
    request_id: u64,
    revision: u64,
    action: CloseResolveAction,
    remember_choice: Option<bool>,
  ) -> Result<oneshot::Receiver<Result<ResolveCloseOutcome, String>>, String> {
    self.stamp_frontend_activity();
    let snap = host.shutdown_snapshot();
    let owned_running = host.is_owned_running_backend();
    let remember = remember_choice == Some(true);

    enum Phase1Decision {
      Immediate(
        Result<ResolveCloseOutcome, String>,
        bool,
        PostShutdownNativeAction,
        bool,
      ),
      Spawn,
    }
    let decision = {
      let mut meta = self.lock_meta();
      let current = self.state_rx.borrow().clone();
      if current.resolving {
        Phase1Decision::Immediate(
          Ok(ResolveCloseOutcome {
            status: ResolveCloseStatus::Busy,
            snapshot: self.snapshot_with_shutdown(snap),
          }),
          false,
          PostShutdownNativeAction::None,
          false,
        )
      } else {
        let Some(p) = current.pending.as_ref() else {
          return Ok(ready_oneshot(Ok(ResolveCloseOutcome {
            status: ResolveCloseStatus::Ignored,
            snapshot: self.snapshot_with_shutdown(snap),
          })));
        };
        if p.request_id != request_id || p.revision != revision {
          return Ok(ready_oneshot(Ok(ResolveCloseOutcome {
            status: ResolveCloseStatus::Stale,
            snapshot: self.snapshot_with_shutdown(snap),
          })));
        }
        let action_allowed = match p.effective_action {
          CloseEffectiveAction::Ask => matches!(
            action,
            CloseResolveAction::Minimize | CloseResolveAction::Quit | CloseResolveAction::Cancel
          ),
          eff => {
            action == CloseResolveAction::Cancel
              || matches!(
                (eff, action),
                (CloseEffectiveAction::Minimize, CloseResolveAction::Minimize)
                  | (CloseEffectiveAction::Quit, CloseResolveAction::Quit)
                  | (
                    CloseEffectiveAction::StopServer,
                    CloseResolveAction::StopServer
                  )
              )
          }
        };
        if !action_allowed {
          return Err(format!(
            "Action {action:?} is not valid for effective action {:?}",
            p.effective_action
          ));
        }
        if remember {
          let pure_window_close = p.sources.len() == 1
            && p.sources[0] == CloseTriggerSource::WindowClose
            && matches!(
              action,
              CloseResolveAction::Minimize | CloseResolveAction::Quit
            );
          if !pure_window_close {
            return Err(
              "rememberChoice is only valid for window-close minimize or quit".to_string(),
            );
          }
          if !owned_running {
            return Err(
              "Cannot save close preference while connected to a server started elsewhere"
                .to_string(),
            );
          }
        }
        if action == CloseResolveAction::StopServer && !owned_running {
          return Err("This server was started elsewhere and cannot be stopped here".to_string());
        }
        if action == CloseResolveAction::Cancel {
          self.state_tx.send_if_modified(|state| {
            state.pending = None;
            meta.pending_since = None;
            record_resolution(
              state,
              request_id,
              revision,
              action,
              CloseResolutionStatus::Cancelled,
            );
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            true
          });
          Phase1Decision::Immediate(
            Ok(ResolveCloseOutcome {
              status: ResolveCloseStatus::Accepted,
              snapshot: self.snapshot_with_shutdown(snap),
            }),
            true,
            PostShutdownNativeAction::None,
            false,
          )
        } else if !can_commit(action, &snap) {
          let mut post = PostShutdownNativeAction::None;
          let mut claimed = false;
          self.state_tx.send_if_modified(|state| {
            record_resolution(
              state,
              request_id,
              revision,
              action,
              CloseResolutionStatus::Superseded,
            );
            post = take_post_shutdown_followup_locked(&mut meta, state, &snap);
            if !matches!(post, PostShutdownNativeAction::None) || meta.pending_window_op.is_some() {
              state.resolving = true;
              claimed = true;
            }
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            true
          });
          Phase1Decision::Immediate(
            Ok(ResolveCloseOutcome {
              status: ResolveCloseStatus::Ignored,
              snapshot: self.snapshot_with_shutdown(snap),
            }),
            true,
            post,
            claimed,
          )
        } else {
          self.state_tx.send_if_modified(|state| {
            state.resolving = true;
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            true
          });
          Phase1Decision::Spawn
        }
      }
    };

    match decision {
      Phase1Decision::Immediate(mut outcome, emit, post, claimed) => {
        if claimed {
          self.finish_owned_post_shutdown_with_host(&host, post);
        } else if emit {
          let _ = host.emit_close_request();
        }
        if let Ok(ref mut out) = outcome {
          out.snapshot = self.snapshot_with_shutdown(host.shutdown_snapshot());
        }
        Ok(ready_oneshot(outcome))
      }
      Phase1Decision::Spawn => {
        let (tx, rx) = oneshot::channel();
        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
          let result = manager
            .run_resolve_executor(host, request_id, revision, action, remember)
            .await;
          let _ = tx.send(result);
        });
        Ok(rx)
      }
    }
  }

  async fn run_resolve_executor<H: CloseHost>(
    self: Arc<Self>,
    host: H,
    request_id: u64,
    revision: u64,
    action: CloseResolveAction,
    remember: bool,
  ) -> Result<ResolveCloseOutcome, String> {
    let mut guard = ExecutorOwnershipGuard::new(
      Arc::clone(&self),
      host.clone(),
      request_id,
      revision,
      action,
    );

    // Phase 2a: independent async preference persistence (outside mutex).
    if remember {
      let behavior = match action {
        CloseResolveAction::Minimize => CloseBehavior::Minimize,
        CloseResolveAction::Quit => CloseBehavior::Quit,
        _ => unreachable!("validated in Phase 1"),
      };
      if let Err(err) = host.persist_close_behavior(behavior).await {
        let snap = host.shutdown_snapshot();
        let post = {
          let mut meta = self.lock_meta();
          let mut post_action = PostShutdownNativeAction::None;
          self.state_tx.send_if_modified(|state| {
            record_resolution(
              state,
              request_id,
              revision,
              action,
              CloseResolutionStatus::Failed,
            );
            post_action = take_post_shutdown_followup_locked(&mut meta, state, &snap);
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            true
          });
          post_action
        };
        guard.mark_finalized();
        self.execute_post_shutdown_action(&host, post);
        self.drain_pending_window_ops_and_release_resolving_with_host(&host);
        guard.disarm();
        return Err(err);
      }
    }

    // Phase 2b: atomic action acceptance commit (under mutex).
    let snap_2b = host.shutdown_snapshot();
    enum Phase2b {
      Commit,
      Ignored(PostShutdownNativeAction),
      Stale(PostShutdownNativeAction),
    }
    let phase_2b = {
      let mut meta = self.lock_meta();
      let mut result = Phase2b::Commit;
      self.state_tx.send_if_modified(|state| {
        if !can_commit(action, &snap_2b) {
          record_resolution(
            state,
            request_id,
            revision,
            action,
            CloseResolutionStatus::Superseded,
          );
          let post = take_post_shutdown_followup_locked(&mut meta, state, &snap_2b);
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          result = Phase2b::Ignored(post);
          return true;
        }
        let matches = state
          .pending
          .as_ref()
          .is_some_and(|p| p.request_id == request_id && p.revision == revision);
        if !matches {
          let post = take_post_shutdown_followup_locked(&mut meta, state, &snap_2b);
          let modified = !matches!(post, PostShutdownNativeAction::None) || state.pending.is_none();
          if modified {
            state.snapshot_version = state.snapshot_version.saturating_add(1);
          }
          result = Phase2b::Stale(post);
          return modified;
        }
        let committed = state.pending.take();
        meta.pending_since = None;
        guard.mark_committed(committed);
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      result
    };
    match phase_2b {
      Phase2b::Ignored(post) => {
        guard.mark_finalized();
        self.execute_post_shutdown_action(&host, post);
        self.drain_pending_window_ops_and_release_resolving_with_host(&host);
        guard.disarm();
        return Ok(ResolveCloseOutcome {
          status: ResolveCloseStatus::Ignored,
          snapshot: self.snapshot_with_shutdown(host.shutdown_snapshot()),
        });
      }
      Phase2b::Stale(post) => {
        guard.mark_finalized();
        self.execute_post_shutdown_action(&host, post);
        self.drain_pending_window_ops_and_release_resolving_with_host(&host);
        guard.disarm();
        return Ok(ResolveCloseOutcome {
          status: ResolveCloseStatus::Stale,
          snapshot: self.snapshot_with_shutdown(host.shutdown_snapshot()),
        });
      }
      Phase2b::Commit => {}
    }

    // Phase 2c: execute committed action (outside mutex).
    let exec_result: Result<bool, String> = match action {
      CloseResolveAction::StopServer => {
        if !host.is_owned_running_backend() {
          Err("This server was started elsewhere and cannot be stopped here".to_string())
        } else {
          Ok(host.stop_server_with_result().accepted)
        }
      }
      CloseResolveAction::Quit => Ok(host.quit_with_result().accepted),
      CloseResolveAction::Minimize => host.hide_main().map(|()| true),
      CloseResolveAction::Cancel => unreachable!("handled in Phase 1"),
    };

    // Phase 3: finalize outcome, resolve post-StopServer follow-up, drain ops, release resolving.
    let snap_3 = host.shutdown_snapshot();
    let (post, outcome_kind) = {
      let mut meta = self.lock_meta();
      let mut post_action = PostShutdownNativeAction::None;
      let outcome = match exec_result {
        Ok(true) => Ok(ResolveCloseStatus::Accepted),
        Ok(false) => Ok(ResolveCloseStatus::Ignored),
        Err(msg) => Err(msg),
      };
      self.state_tx.send_if_modified(|state| {
        let status = match &outcome {
          Ok(ResolveCloseStatus::Accepted) => CloseResolutionStatus::Accepted,
          Ok(_) => CloseResolutionStatus::Superseded,
          Err(_) => CloseResolutionStatus::Failed,
        };
        record_resolution(state, request_id, revision, action, status);
        if outcome.is_err()
          && state.pending.is_none()
          && !is_exit_active(&snap_3)
          && snap_3.action.is_none()
        {
          if let Some(mut restored) = guard.committed_pending.take() {
            restored.revision = restored.revision.saturating_add(1);
            state.pending = Some(restored);
            meta.pending_since = Some(Instant::now());
          }
        }
        post_action = take_post_shutdown_followup_locked(&mut meta, state, &snap_3);
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      (post_action, outcome)
    };
    guard.mark_finalized();
    self.execute_post_shutdown_action(&host, post);
    self.drain_pending_window_ops_and_release_resolving_with_host(&host);
    guard.disarm();
    outcome_kind.map(|status| ResolveCloseOutcome {
      status,
      snapshot: self.snapshot_with_shutdown(host.shutdown_snapshot()),
    })
  }
}

fn ready_oneshot<T>(value: T) -> oneshot::Receiver<T> {
  let (tx, rx) = oneshot::channel();
  let _ = tx.send(value);
  rx
}
