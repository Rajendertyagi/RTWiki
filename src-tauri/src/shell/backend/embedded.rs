use super::listener::{InstallError, ListenerControl, HEALTH_PROBE_TIMEOUT};
use super::options::BackendError;
use crate::core::db::DbWorker;
use crate::core::shutdown_intent::{ShutdownAction, ShutdownIntent};
use crate::core::state::AppState;
use crate::shell::lifecycle::{Lifecycle, ShutdownOutcome, ShutdownState, ShutdownWait};
use axum::Router;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// The running in-process backend: the one [`AppState`], its [`Lifecycle`]
/// (startup maintenance, schedule, persistent shutdown coordinator) and the
/// swappable listener.
pub struct EmbeddedBackend {
  pub(super) state: Arc<AppState>,
  pub(super) lifecycle: Lifecycle,
  pub(super) listener: Arc<ListenerControl>,
  pub(super) router: Router,
  /// Shared with `LifecycleInner` from before coordinator start (`GC-H4`).
  pub(super) restart: Arc<tokio::sync::Mutex<()>>,
}

impl EmbeddedBackend {
  /// The origin the window/browser should load.
  pub fn url(&self) -> String {
    format!("http://{}:{}/", self.host(), self.current_port())
  }

  fn host(&self) -> &str {
    &self.state.config.host
  }

  /// The live listening port (the rebind updates it).
  pub fn current_port(&self) -> u16 {
    self
      .listener
      .current_port()
      .unwrap_or_else(|| self.state.current_port())
  }

  pub fn is_listening(&self) -> bool {
    self.listener.is_listening()
  }

  /// Shared upgrade-only shutdown intent (`POST /api/shutdown`, restore
  /// finalizer, and desktop shell all write here).
  pub fn shutdown_intent(&self) -> Arc<ShutdownIntent> {
    Arc::clone(&self.state.shutdown_intent)
  }

  /// Current published coordinator state.
  pub fn shutdown_state(&self) -> ShutdownState {
    self.lifecycle.state()
  }

  /// Subscribes to the single `ShutdownState` watch channel.
  pub fn subscribe_shutdown_state(&self) -> watch::Receiver<ShutdownState> {
    self.lifecycle.subscribe_state()
  }

  /// Deterministic single source for whether this backend still holds
  /// unsettled owned resources.
  pub fn has_owned_work(&self) -> bool {
    self.lifecycle.has_owned_work()
  }

  /// True once the database worker has begun shutdown (test/observability).
  pub fn database_is_closed(&self) -> bool {
    self.state.db.is_shutdown()
  }

  /// The database worker this backend owns.
  pub fn database(&self) -> Arc<DbWorker> {
    Arc::clone(&self.state.db)
  }

  /// Awaits terminal completion (`ShutdownState::Finished`) from the
  /// persistent shutdown coordinator (`watch_embedded_shutdown` emits
  /// `backend:stopped` only after this returns).
  pub async fn wait_for_shutdown(&self) -> ShutdownOutcome {
    self.lifecycle.wait_for_any_finished().await
  }

  /// Requests `action` on the shared [`ShutdownIntent`] and waits up to
  /// `deadline` for a sequence-matched `Finished` outcome (`GC-H3`).
  pub async fn shutdown_with_action(
    &self,
    action: ShutdownAction,
    deadline: Duration,
  ) -> ShutdownWait {
    self.lifecycle.request_shutdown(action, deadline).await
  }

  /// Sequence-matched wait for `ShutdownState::Finished` without issuing a new
  /// intent request (`GC-H3`).
  pub async fn wait_for_finished(
    &self,
    min_action: ShutdownAction,
    min_sequence: u64,
    deadline: Duration,
  ) -> ShutdownWait {
    self
      .lifecycle
      .wait_for_finished(min_action, min_sequence, deadline)
      .await
  }

  /// Convenience shutdown helper requesting [`ShutdownAction::Quit`].
  pub async fn shutdown(&self, deadline: Duration) -> ShutdownWait {
    self
      .shutdown_with_action(ShutdownAction::Quit, deadline)
      .await
  }

  /// Rebind the listener to `port` without ever stopping the working server
  /// first (`GC-H4`): checks `shutdown_intent.is_requested()` immediately,
  /// takes the shared `restart` mutex with `try_lock`, publishes all port state
  /// atomically before any cancellable old-listener drain wait, and keeps the
  /// restart mutex held through the post-publish `on_handoff` step (e.g.
  /// desktop WebView navigation).
  pub async fn restart_on_port_with_handoff<P, H, Fut, T>(
    &self,
    port: u16,
    drain_timeout: Duration,
    on_publish: P,
    on_handoff: H,
  ) -> Result<T, BackendError>
  where
    P: FnOnce(u16),
    H: FnOnce(u16) -> Fut,
    Fut: std::future::Future<Output = Result<T, BackendError>>,
  {
    if self.state.shutdown_intent.is_requested() {
      return Err(BackendError::Message(
        "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
      ));
    }
    let old_port = self.current_port();
    let Ok(_guard) = self.restart.try_lock() else {
      return Err(BackendError::RestartRefused {
        port,
        old_port,
        reason: "a server restart or shutdown is already in progress".to_string(),
      });
    };
    if self.state.shutdown_intent.is_requested() {
      return Err(BackendError::Message(
        "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
      ));
    }
    let old_port = self.current_port();
    if port == old_port && self.listener.is_ready().await {
      log::info!("RTWiki backend already listening on port {port}; nothing to restart");
      on_publish(old_port);
      if self.state.shutdown_intent.is_requested() {
        return Err(BackendError::Message(
          "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
        ));
      }
      return on_handoff(old_port).await;
    }
    let prepared = match self.listener.bind(port).await {
      Ok(prepared) => prepared,
      Err(err) => {
        let reason = if err.kind() == std::io::ErrorKind::AddrInUse {
          format!("port {port} is already in use")
        } else {
          err.to_string()
        };
        return Err(BackendError::RestartRefused {
          port,
          old_port,
          reason,
        });
      }
    };
    let bound = prepared.port();
    let state_ref = &self.state;
    if let Err(err) = self
      .listener
      .install_probed(
        prepared,
        self.router.clone(),
        drain_timeout,
        HEALTH_PROBE_TIMEOUT,
        &self.state.shutdown_intent,
        move |published_port| {
          state_ref.set_current_port(published_port);
          on_publish(published_port);
        },
      )
      .await
    {
      return Err(match err {
        InstallError::ShutdownRequested => {
          BackendError::Message("The RTWiki backend has stopped; reopen RTWiki.".to_string())
        }
        InstallError::RetiringBusy => BackendError::RestartRefused {
          port,
          old_port,
          reason: "the previous HTTP listener is still draining".to_string(),
        },
        InstallError::ProbingBusy => BackendError::RestartRefused {
          port,
          old_port,
          reason: "a previous candidate HTTP listener is still draining".to_string(),
        },
        InstallError::ReplacementNotReady(detail) => BackendError::RestartRefused {
          port,
          old_port,
          reason: format!("replacement health check failed ({detail})"),
        },
        InstallError::OwnershipChanged => BackendError::RestartRefused {
          port,
          old_port,
          reason: "listener ownership changed during restart".to_string(),
        },
      });
    }
    log::info!("RTWiki backend listening on http://{}:{bound}", self.host());
    if self.state.shutdown_intent.is_requested() {
      return Err(BackendError::Message(
        "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
      ));
    }
    on_handoff(bound).await
  }

  /// Rebind the listener to `port` without a desktop handoff step.
  pub async fn restart_on_port(
    &self,
    port: u16,
    drain_timeout: Duration,
  ) -> Result<u16, BackendError> {
    self
      .restart_on_port_with_handoff(
        port,
        drain_timeout,
        |_| {},
        |bound| async move { Ok(bound) },
      )
      .await
  }
}

/// What happened when the listener was asked to bind.
pub(super) enum BindOutcome {
  Bound(u16),
  InUse,
  Failed(std::io::Error),
}

/// Outcome of [`start_backend`].
pub enum BackendStart {
  /// This process now serves the HTTP backend.
  Running(Arc<EmbeddedBackend>),
  /// Another RTWiki already answers `/health`; nothing was created and the
  /// caller should show/open its URL instead.
  ExistingInstance { url: String },
}

impl std::fmt::Debug for BackendStart {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Running(_) => f.write_str("BackendStart::Running(..)"),
      Self::ExistingInstance { url } => f
        .debug_struct("BackendStart::ExistingInstance")
        .field("url", url)
        .finish(),
    }
  }
}
