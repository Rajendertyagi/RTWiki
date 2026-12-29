//! Serialized main-window show/hide ownership, terminating deferred window-op
//! drain, and external-shutdown notification (`P2-6` Parts 2 & 4).

use super::types::{
  is_exit_active, record_resolution, take_post_shutdown_followup_locked, CloseExecutionMeta,
  CloseHost, CloseRequestState, CloseResolutionStatus, CloseResolveAction, PendingWindowOp,
  PostShutdownNativeAction, WindowOpOutcome,
};
use super::CloseRequestManager;
use crate::desktop::state::ShellState;
use crate::desktop::window::{hide_main, show_main};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

struct WindowOpOwnershipGuard<H: CloseHost> {
  manager: Arc<CloseRequestManager>,
  host: H,
  pending_hide_followup: Option<(u64, u64)>,
  armed: bool,
}

impl<H: CloseHost> WindowOpOwnershipGuard<H> {
  fn new(manager: Arc<CloseRequestManager>, host: H) -> Self {
    Self {
      manager,
      host,
      pending_hide_followup: None,
      armed: true,
    }
  }

  fn with_hide_followup(
    manager: Arc<CloseRequestManager>,
    host: H,
    followup: Option<(u64, u64)>,
  ) -> Self {
    Self {
      manager,
      host,
      pending_hide_followup: followup,
      armed: true,
    }
  }

  fn take_hide_followup(&mut self) -> Option<(u64, u64)> {
    self.pending_hide_followup.take()
  }

  fn disarm(&mut self) {
    self.armed = false;
  }
}

impl<H: CloseHost> Drop for WindowOpOwnershipGuard<H> {
  fn drop(&mut self) {
    if !self.armed {
      return;
    }
    if let Some((req_id, rev)) = self.pending_hide_followup.take() {
      let _meta = self.manager.lock_meta();
      self.manager.state_tx.send_if_modified(|state| {
        record_resolution(
          state,
          req_id,
          rev,
          CloseResolveAction::Minimize,
          CloseResolutionStatus::Failed,
        );
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
    }
    self
      .manager
      .drain_pending_window_ops_and_release_resolving_with_host(&self.host);
  }
}

impl CloseRequestManager {
  pub(super) fn queue_show_locked(
    meta: &mut CloseExecutionMeta,
    state: &mut CloseRequestState,
  ) -> bool {
    let mut modified = false;
    if let Some(PendingWindowOp::Hide {
      followup: Some((req_id, rev)),
    }) = meta.pending_window_op
    {
      record_resolution(
        state,
        req_id,
        rev,
        CloseResolveAction::Minimize,
        CloseResolutionStatus::Superseded,
      );
      state.snapshot_version = state.snapshot_version.saturating_add(1);
      modified = true;
    }
    meta.pending_window_op = Some(PendingWindowOp::Show);
    modified
  }

  pub(crate) fn request_show_main(app: &AppHandle) -> Result<WindowOpOutcome, String> {
    let Some(state) = app.try_state::<ShellState>() else {
      return show_main(app).map(|()| WindowOpOutcome::Completed);
    };
    state.close_request.request_show_main_with_host(app)
  }

  pub(crate) fn request_show_main_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
  ) -> Result<WindowOpOutcome, String> {
    if is_exit_active(&host.shutdown_snapshot()) {
      return Ok(WindowOpOutcome::SkippedExitActive);
    }
    let claimed = {
      let mut meta = self.lock_meta();
      let mut did_claim = false;
      self.state_tx.send_if_modified(|state| {
        if state.resolving {
          Self::queue_show_locked(&mut meta, state)
        } else {
          state.resolving = true;
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          did_claim = true;
          true
        }
      });
      did_claim
    };
    if !claimed {
      return Ok(WindowOpOutcome::Queued);
    }
    let mut guard = WindowOpOwnershipGuard::new(Arc::clone(self), host.clone());
    let res = host.show_main();
    if res.is_ok() {
      host.mark_window_revealed();
    }
    self.drain_pending_window_ops_and_release_resolving_with_host(host);
    guard.disarm();
    res.map(|()| WindowOpOutcome::Completed)
  }

  pub(crate) fn request_hide_main(
    app: &AppHandle,
    followup: Option<(u64, u64)>,
  ) -> Result<WindowOpOutcome, String> {
    let Some(state) = app.try_state::<ShellState>() else {
      return hide_main(app).map(|()| WindowOpOutcome::Completed);
    };
    state
      .close_request
      .request_hide_main_with_host(app, followup)
  }

  pub(crate) fn request_hide_main_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
    followup: Option<(u64, u64)>,
  ) -> Result<WindowOpOutcome, String> {
    let exit_active = is_exit_active(&host.shutdown_snapshot());
    let (claimed, skipped_exit, superseded_emit) = {
      let mut meta = self.lock_meta();
      let mut did_claim = false;
      let mut did_skip_exit = false;
      let mut did_supersede = false;
      self.state_tx.send_if_modified(|state| {
        if exit_active {
          did_skip_exit = true;
          if let Some((req_id, rev)) = followup {
            record_resolution(
              state,
              req_id,
              rev,
              CloseResolveAction::Minimize,
              CloseResolutionStatus::Superseded,
            );
            state.snapshot_version = state.snapshot_version.saturating_add(1);
            did_supersede = true;
            return true;
          }
          return false;
        }
        if state.resolving {
          match meta.pending_window_op {
            None => {
              meta.pending_window_op = Some(PendingWindowOp::Hide { followup });
              false
            }
            Some(PendingWindowOp::Hide { followup: prev }) => {
              let mut modified = false;
              if let Some((prev_id, prev_rev)) = prev {
                record_resolution(
                  state,
                  prev_id,
                  prev_rev,
                  CloseResolveAction::Minimize,
                  CloseResolutionStatus::Superseded,
                );
                state.snapshot_version = state.snapshot_version.saturating_add(1);
                did_supersede = true;
                modified = true;
              }
              meta.pending_window_op = Some(PendingWindowOp::Hide { followup });
              modified
            }
            Some(PendingWindowOp::Show) => {
              if let Some((req_id, rev)) = followup {
                record_resolution(
                  state,
                  req_id,
                  rev,
                  CloseResolveAction::Minimize,
                  CloseResolutionStatus::Superseded,
                );
                state.snapshot_version = state.snapshot_version.saturating_add(1);
                did_supersede = true;
                true
              } else {
                false
              }
            }
          }
        } else {
          state.resolving = true;
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          did_claim = true;
          true
        }
      });
      (did_claim, did_skip_exit, did_supersede)
    };
    if skipped_exit {
      if superseded_emit {
        let _ = host.emit_close_request();
      }
      return Ok(WindowOpOutcome::SkippedExitActive);
    }
    if !claimed {
      if superseded_emit {
        let _ = host.emit_close_request();
      }
      return Ok(WindowOpOutcome::Queued);
    }
    let mut guard =
      WindowOpOwnershipGuard::with_hide_followup(Arc::clone(self), host.clone(), followup);
    let res = host.hide_main();
    if let Some((req_id, rev)) = guard.take_hide_followup() {
      let status = if res.is_ok() {
        CloseResolutionStatus::Accepted
      } else {
        CloseResolutionStatus::Failed
      };
      let _meta = self.lock_meta();
      self.state_tx.send_if_modified(|state| {
        record_resolution(state, req_id, rev, CloseResolveAction::Minimize, status);
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
    }
    self.drain_pending_window_ops_and_release_resolving_with_host(host);
    guard.disarm();
    res.map(|()| WindowOpOutcome::Completed)
  }

  pub(super) fn drain_pending_window_ops_and_release_resolving_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
  ) {
    enum DrainStep {
      Recheck,
      Op(PendingWindowOp),
      PostAction(PostShutdownNativeAction),
      Done,
    }
    loop {
      let Ok(snap) = std::panic::catch_unwind(AssertUnwindSafe(|| host.shutdown_snapshot())) else {
        log::error!("shutdown_snapshot panicked while draining close-request window ops");
        let mut meta = self.lock_meta();
        meta.shutdown_recheck_needed = false;
        self.state_tx.send_if_modified(|state| {
          state.resolving = false;
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          true
        });
        break;
      };
      let exit_active = is_exit_active(&snap);
      let step = {
        let mut meta = self.lock_meta();
        let mut next_step = DrainStep::Done;
        self.state_tx.send_if_modified(|state| {
          if std::mem::take(&mut meta.shutdown_recheck_needed) {
            next_step = DrainStep::Recheck;
            return false;
          }
          if let Some(op) = meta.pending_window_op.take() {
            if !exit_active {
              next_step = DrainStep::Op(op);
              return false;
            }
            if let PendingWindowOp::Hide {
              followup: Some((req_id, rev)),
            } = op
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
          if state.pending.is_some() {
            let post = take_post_shutdown_followup_locked(&mut meta, state, &snap);
            if !matches!(post, PostShutdownNativeAction::None) {
              state.snapshot_version = state.snapshot_version.saturating_add(1);
              next_step = DrainStep::PostAction(post);
              return true;
            }
            if let Some(op) = meta.pending_window_op.take() {
              state.snapshot_version = state.snapshot_version.saturating_add(1);
              next_step = DrainStep::Op(op);
              return true;
            }
          }
          state.resolving = false;
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          next_step = DrainStep::Done;
          true
        });
        next_step
      };
      match step {
        DrainStep::Recheck => continue,
        DrainStep::Op(PendingWindowOp::Show) => {
          match std::panic::catch_unwind(AssertUnwindSafe(|| {
            let res = host.show_main();
            if res.is_ok() {
              host.mark_window_revealed();
            }
            res
          })) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => log::warn!("Deferred show_main failed: {err}"),
            Err(_) => log::error!("Deferred show_main panicked"),
          }
        }
        DrainStep::Op(PendingWindowOp::Hide { followup }) => {
          let res = match std::panic::catch_unwind(AssertUnwindSafe(|| host.hide_main())) {
            Ok(res) => res,
            Err(_) => {
              log::error!("Deferred hide_main panicked");
              Err("Deferred hide_main panicked".to_string())
            }
          };
          if let Some((req_id, rev)) = followup {
            let status = if res.is_ok() {
              CloseResolutionStatus::Accepted
            } else {
              CloseResolutionStatus::Failed
            };
            let _meta = self.lock_meta();
            self.state_tx.send_if_modified(|state| {
              record_resolution(state, req_id, rev, CloseResolveAction::Minimize, status);
              state.snapshot_version = state.snapshot_version.saturating_add(1);
              true
            });
          }
          if let Err(err) = res {
            log::warn!("Deferred hide_main failed: {err}");
          }
        }
        DrainStep::PostAction(post) => {
          self.execute_post_shutdown_action(host, post);
        }
        DrainStep::Done => {
          if std::panic::catch_unwind(AssertUnwindSafe(|| host.emit_close_request())).is_err() {
            log::error!("emit_close_request panicked after draining close-request ops");
          }
          break;
        }
      }
    }
  }

  pub(super) fn finish_owned_post_shutdown_with_host<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
    post: PostShutdownNativeAction,
  ) {
    let mut guard = WindowOpOwnershipGuard::new(Arc::clone(self), host.clone());
    self.execute_post_shutdown_action(host, post);
    self.drain_pending_window_ops_and_release_resolving_with_host(host);
    guard.disarm();
  }

  pub(super) fn execute_post_shutdown_action<H: CloseHost>(
    self: &Arc<Self>,
    host: &H,
    action: PostShutdownNativeAction,
  ) {
    match action {
      PostShutdownNativeAction::None => {}
      PostShutdownNativeAction::QuitFollowup {
        request_id,
        revision,
      } => {
        let status = match std::panic::catch_unwind(AssertUnwindSafe(|| host.quit_with_result())) {
          Ok(res) if res.accepted => CloseResolutionStatus::Accepted,
          Ok(_) => CloseResolutionStatus::Superseded,
          Err(_) => {
            log::error!("Post-shutdown quit follow-up panicked for request {request_id}");
            CloseResolutionStatus::Failed
          }
        };
        let _meta = self.lock_meta();
        self.state_tx.send_if_modified(|state| {
          record_resolution(
            state,
            request_id,
            revision,
            CloseResolveAction::Quit,
            status,
          );
          state.snapshot_version = state.snapshot_version.saturating_add(1);
          true
        });
      }
    }
  }

  pub(crate) fn on_external_shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<ShellState>() {
      state.close_request.on_external_shutdown_with_host(app);
    }
  }

  pub(crate) fn on_external_shutdown_with_host<H: CloseHost>(self: &Arc<Self>, host: &H) {
    let snap = host.shutdown_snapshot();
    let (post, claimed_resolving) = {
      let mut meta = self.lock_meta();
      let mut post_action = PostShutdownNativeAction::None;
      let mut claimed = false;
      self.state_tx.send_if_modified(|state| {
        if is_exit_active(&snap)
          && matches!(meta.pending_window_op, Some(PendingWindowOp::Hide { .. }))
        {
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
        if state.resolving {
          meta.shutdown_recheck_needed = true;
        } else if state.pending.is_some() {
          post_action = take_post_shutdown_followup_locked(&mut meta, state, &snap);
          if !matches!(post_action, PostShutdownNativeAction::None)
            || meta.pending_window_op.is_some()
          {
            state.resolving = true;
            claimed = true;
          }
        }
        state.snapshot_version = state.snapshot_version.saturating_add(1);
        true
      });
      (post_action, claimed)
    };
    if claimed_resolving {
      self.finish_owned_post_shutdown_with_host(host, post);
    } else {
      let _ = host.emit_close_request();
    }
  }
}
