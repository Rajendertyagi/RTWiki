use super::listener::ListenerControl;
use super::options::BackendError;
use crate::core::db::DbWorker;
use crate::core::state::AppState;
use crate::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use axum::Router;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The running in-process backend: the one [`AppState`], its [`Lifecycle`]
/// (startup maintenance, schedule, shutdown) and the swappable listener.
pub struct EmbeddedBackend {
  pub(super) state: Arc<AppState>,
  pub(super) lifecycle: Lifecycle,
  pub(super) listener: Arc<ListenerControl>,
  pub(super) router: Router,
  pub(super) restart: tokio::sync::Mutex<()>,
  pub(super) stopped: AtomicBool,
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

  fn is_stopped(&self) -> bool {
    self.stopped.load(Ordering::SeqCst)
  }

  /// The token the HTTP shutdown/restore routes cancel; the shell watches it.
  pub fn shutdown_signal(&self) -> CancellationToken {
    self.state.shutdown_signal.clone()
  }

  /// True once the database worker has begun shutdown (test/observability).
  pub fn database_is_closed(&self) -> bool {
    self.state.db.is_shutdown()
  }

  /// The database worker this backend owns. The desktop shell attaches its
  /// geometry writer and close-behaviour refresh here; a borrowed or failed
  /// start has no worker, so shell settings are never written into another
  /// instance's database.
  pub fn database(&self) -> Arc<DbWorker> {
    Arc::clone(&self.state.db)
  }

  /// The token→shutdown glue the shell watcher runs: waits for the HTTP
  /// shutdown token (cancelled by `POST /api/shutdown` or a successful
  /// restore), then runs the bounded lifecycle shutdown. Extracted from the
  /// Tauri watcher so the path is testable headlessly.
  pub async fn shutdown_on_signal(&self, deadline: Duration) -> ShutdownOutcome {
    self.state.shutdown_signal.cancelled().await;
    self.shutdown(deadline).await
  }

  /// Runs the Phase 8 shutdown sequence (listener drain included through the
  /// `stop_accepting` hook), then retires the parser worker pool. Idempotent
  /// through [`Lifecycle`]. Serialised with a rebind so a restart and a
  /// shutdown can never interleave.
  pub async fn shutdown(&self, deadline: Duration) -> ShutdownOutcome {
    let _guard = self.restart.lock().await;
    let started = std::time::Instant::now();
    let outcome = self.lifecycle.request_shutdown(deadline).await;
    // No parser process outlives the app: kill and reap idle workers, refuse
    // new parses, and give in-flight parses the rest of the deadline to hand
    // their workers back (they retire instead of pooling). A deferred
    // shutdown keeps running, so it leaves the pool alone.
    if !matches!(outcome, ShutdownOutcome::Deferred { .. }) {
      // Only a shutdown that actually ran retires the backend. A deferred
      // one (a restore still holds the gate) must stay restartable, so
      // `restart_on_port` keeps working and a later attempt can complete.
      self.stopped.store(true, Ordering::SeqCst);
      // The admission barrier has passed, so no restore holds its permit --
      // but a restore task may still be finishing its settlement tail. Join
      // its handle from the gate's slot (bounded) here, on every shutdown
      // path, so dropping the runtime can never unwind it before it recorded
      // the outcome. The slot lock is taken here, never while `GateState` is
      // held (NEW-5).
      let remaining = deadline.saturating_sub(started.elapsed());
      match crate::features::backup::restore_gate()
        .join_restore_task(remaining)
        .await
      {
        Ok(true) => {}
        Ok(false) => log::warn!(
          "The restore task did not finish before the shutdown deadline; its settlement may be incomplete"
        ),
        Err(_) => log::warn!(
          "The restore task's handle slot could not be locked for the shutdown join"
        ),
      }
      let pool = self.state.parser_pool.clone();
      let remaining = deadline.saturating_sub(started.elapsed());
      if let Ok(false) = tokio::task::spawn_blocking(move || pool.shutdown(remaining)).await {
        log::warn!(
          "Parser worker pool did not retire within the shutdown deadline; its workers are still bounded by their parse deadlines"
        );
      }
    }
    outcome
  }

  /// Rebind the listener to `port` without ever stopping the working server
  /// first: the replacement is bound on the requested port *before* the old
  /// listener is touched. An occupied port therefore leaves the existing
  /// server serving and answers the typed [`BackendError::RestartRefused`].
  /// The same healthy port is a no-op. Updates the live port the settings API
  /// reports.
  pub async fn restart_on_port(
    &self,
    port: u16,
    drain_timeout: Duration,
  ) -> Result<u16, BackendError> {
    let _guard = self.restart.lock().await;
    if self.is_stopped() {
      return Err(BackendError::Message(
        "The RTWiki backend has stopped; reopen RTWiki.".to_string(),
      ));
    }
    let old_port = self.current_port();
    // Readiness comes from the owned task lifecycle, not the last published
    // port: after a timed-out stop the port is already unpublished while the
    // serve task may still be running.
    if port == old_port && self.listener.is_ready().await {
      log::info!("RTWiki backend already listening on port {port}; nothing to restart");
      return Ok(old_port);
    }
    // Bind the replacement FIRST. Until this succeeds the running server is
    // untouched, so an occupied port is a refusal, not an outage.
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
    if !self
      .listener
      .install(prepared, self.router.clone(), drain_timeout)
      .await
    {
      return Err(BackendError::RestartRefused {
        port,
        old_port,
        reason: "the previous HTTP listener is still draining".to_string(),
      });
    }
    self.state.set_current_port(bound);
    log::info!("RTWiki backend listening on http://{}:{bound}", self.host());
    Ok(bound)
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
