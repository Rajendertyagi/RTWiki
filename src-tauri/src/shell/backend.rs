//! Embedded Rust backend runtime for the desktop shell (Phase 9).
//!
//! This is the in-process replacement for the `RTWikiServer.exe` child: it
//! builds the real production [`AppState`] from executable-relative
//! [`RuntimePaths`], runs the Phase 8 [`Lifecycle`] startup order, binds the
//! Axum [`build_router`] listener on the configured loopback port with
//! `axum::serve`, and can drain/rebind that listener for a port change
//! without restarting the process or the database.
//!
//! ```text
//! start_backend
//!   1. /health probe        another RTWiki answers -> ExistingInstance, nothing created
//!   2. writable dirs        data/ and logs/ must be writable (clear error, no fallback)
//!   3. logger + web assets  logs/rtwiki.log; web/index.html must exist
//!   4. DbWorker             open -> pragmas -> migrations -> integrity check
//!   5. Lifecycle::start     unclean report, sweep, recovery, reclaim, schedule
//!   6. listener bind        loopback host:port (occupied -> Bun's port message)
//!   7. mark_listener_ready  data/clean-exit is created only after the bind
//! ```
//!
//! The listener is owned by [`ListenerControl`]: one serve task per bound
//! port, cancelled and drained (bounded) on shutdown or before a rebind. The
//! clean shutdown sequence itself is [`Lifecycle::request_shutdown`], which
//! calls back into that control through its `stop_accepting` hook so the
//! Phase 8 ordering (stop accepting -> full save -> close DB -> marker ->
//! logger) is preserved exactly.
//!
//! No Tauri type appears here; `src-tauri/src/lib.rs` owns the window, tray
//! and browser wiring. `RTWIKI_SHELL_BACKEND=sidecar` selects the previous
//! process model in the shell (this module is not used then).

use crate::core::config::{
  create_config, CreateConfigOverrides, RuntimePaths, DEFAULT_HOST, DEFAULT_PORT,
  SHUTDOWN_DRAIN_TIMEOUT_MS,
};
use crate::core::db::DbWorker;
use crate::core::logging::{
  create_logger, LoggerOptions, PathRedactionContext, SharedLogger,
};
use crate::core::state::AppState;
use crate::http::router::build_router;
use crate::shell::lifecycle::{
  Lifecycle, LifecycleOptions, ShutdownOutcome, StartupOutcome, StopAccepting,
};
use crate::shell::startup::{self, ExistingInstanceProbe};
use axum::Router;
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Environment variable selecting the shell's server process model.
/// `sidecar` restores the previous `RTWikiServer.exe` child; anything else
/// (including unset) starts the embedded backend. The sidecar code stays
/// compiled either way, so this is a one-word rollback.
pub const BACKEND_MODE_ENV: &str = "RTWIKI_SHELL_BACKEND";
/// The value of [`BACKEND_MODE_ENV`] that selects the sidecar.
pub const BACKEND_MODE_SIDECAR: &str = "sidecar";

/// Which process model the shell uses to host the HTTP backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendMode {
  /// The Rust backend runs in this process (default after the cutover).
  Embedded,
  /// The previous model: spawn and supervise `RTWikiServer.exe`.
  Sidecar,
}

impl BackendMode {
  /// Pure selection from an environment value, so the rollback switch is
  /// testable without touching the process environment.
  pub fn from_env_value(raw: Option<&str>) -> Self {
    match raw {
      Some(value) if value.trim().eq_ignore_ascii_case(BACKEND_MODE_SIDECAR) => Self::Sidecar,
      _ => Self::Embedded,
    }
  }

  pub fn from_env() -> Self {
    Self::from_env_value(std::env::var(BACKEND_MODE_ENV).ok().as_deref())
  }

  pub fn uses_sidecar(self) -> bool {
    self == Self::Sidecar
  }
}

/// Bounded drain before a listener is stopped for shutdown or a rebind.
/// Matches Bun's `SHUTDOWN_DRAIN_TIMEOUT_MS` (`bootstrap.ts:565`).
pub const LISTENER_DRAIN_TIMEOUT: Duration = Duration::from_millis(SHUTDOWN_DRAIN_TIMEOUT_MS);

/// Options for [`start_backend`]. Schedule intervals default to the production
/// values inside [`Lifecycle`]; tests pass long ones.
#[derive(Debug, Clone)]
pub struct BackendOptions {
  pub host: String,
  pub port: u16,
  pub schedule_check_interval: Option<Duration>,
  pub schedule_kickoff: Option<Duration>,
}

impl Default for BackendOptions {
  fn default() -> Self {
    Self {
      host: DEFAULT_HOST.to_string(),
      port: DEFAULT_PORT,
      schedule_check_interval: None,
      schedule_kickoff: None,
    }
  }
}

/// Typed startup/restart failures. Every message is user-facing: the shell
/// shows it in the fatal dialog and writes it to the logs unchanged.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
  /// Bun's exact `portInUseMessage` (`bootstrap.ts:202-213`).
  #[error(
    "Failed to start server: port {port} is already in use.\n\nTo use a different port, start RTWiki with:\n  RTWiki.exe --port <other-port>\n\nIf another copy of RTWiki is already running, close it first.\n\nRTWiki has stopped."
  )]
  PortInUse { port: u16 },
  #[error(
    "The web assets are missing: expected {0}. Build the frontend (bun run build:web) or reinstall RTWiki."
  )]
  MissingWebAssets(PathBuf),
  #[error(
    "RTWiki cannot write to {path}: {detail}. Move RTWiki to a writable folder or fix its permissions."
  )]
  Unwritable { path: PathBuf, detail: String },
  #[error("The database could not be opened: {0}")]
  Database(String),
  #[error("The backend could not start: {0}")]
  Lifecycle(String),
  #[error("The HTTP listener could not start: {0}")]
  Listener(String),
  #[error(
    "Failed to restart on port {port}: {reason}. RTWiki is still running on port {old_port}."
  )]
  RestartRefused {
    port: u16,
    old_port: u16,
    reason: String,
  },
  #[error(
    "Failed to restart on port {port}: {reason}. Reconnecting on port {old_port} failed too: {rollback}. Reopen RTWiki."
  )]
  RestartFailed {
    port: u16,
    old_port: u16,
    reason: String,
    rollback: String,
  },
  #[error("{0}")]
  Message(String),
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

/// One bound listener: the serve task's cancellation token and the channel it
/// signals completion on (so a synchronous shutdown hook can wait without
/// needing the async runtime).
struct ListenerSlot {
  port: u16,
  cancel: CancellationToken,
  done: mpsc::Receiver<()>,
}

/// Owns the current Axum listener and swaps it for a rebind.
struct ListenerControl {
  host: String,
  current: Mutex<Option<ListenerSlot>>,
}

impl ListenerControl {
  fn new(host: impl Into<String>) -> Self {
    Self {
      host: host.into(),
      current: Mutex::new(None),
    }
  }

  /// Binds `requested_port` and starts serving `router` on it. Returns the
  /// actually bound port (relevant for port 0 in tests). A previous listener
  /// must have been stopped first; refusing here prevents a leaked serve task.
  async fn start(&self, requested_port: u16, router: Router) -> std::io::Result<u16> {
    if self.is_listening() {
      return Err(std::io::Error::other(
        "a listener is already running; stop it before rebinding",
      ));
    }
    let addr = resolve_bind_addr(&self.host, requested_port)?;
    let listener = TcpListener::bind(addr).await?;
    let port = listener.local_addr()?.port();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let (done_tx, done_rx) = mpsc::channel();
    tokio::spawn(async move {
      let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move { token.cancelled().await })
        .await;
      // Signal before logging: the drain waiter only needs the task gone.
      let _ = done_tx.send(());
      if let Err(err) = result {
        log::error!("Embedded HTTP server error: {err}");
      }
    });
    let mut guard = self
      .current
      .lock()
      .map_err(|_| std::io::Error::other("listener state lock poisoned"))?;
    *guard = Some(ListenerSlot {
      port,
      cancel,
      done: done_rx,
    });
    Ok(port)
  }

  /// Cancels the current listener and waits up to `timeout` for the serve
  /// task to finish draining. A timeout is reported as a warning, not an
  /// error: the listener already accepts no new connections, and Bun's
  /// shutdown force-closes after the same bound rather than hanging
  /// (`bootstrap.ts:564-571`). Returns true when the drain completed.
  fn stop(&self, timeout: Duration) -> bool {
    let slot = match self.current.lock() {
      Ok(mut guard) => guard.take(),
      Err(poisoned) => poisoned.into_inner().take(),
    };
    let Some(slot) = slot else {
      return true;
    };
    slot.cancel.cancel();
    match slot.done.recv_timeout(timeout) {
      Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => true,
      Err(mpsc::RecvTimeoutError::Timeout) => {
        log::warn!(
          "HTTP listener did not drain within {timeout:?}; continuing (it accepts no new connections)"
        );
        false
      }
    }
  }

  fn current_port(&self) -> Option<u16> {
    self
      .current
      .lock()
      .ok()
      .and_then(|guard| guard.as_ref().map(|slot| slot.port))
  }

  fn is_listening(&self) -> bool {
    self
      .current
      .lock()
      .map(|guard| guard.is_some())
      .unwrap_or(false)
  }
}

fn resolve_bind_addr(host: &str, port: u16) -> std::io::Result<SocketAddr> {
  use std::net::ToSocketAddrs;
  (host, port)
    .to_socket_addrs()?
    .next()
    .ok_or_else(|| std::io::Error::other(format!("could not resolve {host}:{port}")))
}

/// The running in-process backend: the one [`AppState`], its [`Lifecycle`]
/// (startup maintenance, schedule, shutdown) and the swappable listener.
pub struct EmbeddedBackend {
  state: Arc<AppState>,
  lifecycle: Lifecycle,
  listener: Arc<ListenerControl>,
  router: Router,
  restart: tokio::sync::Mutex<()>,
  stopped: AtomicBool,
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

  /// Runs the Phase 8 shutdown sequence (listener drain included through the
  /// `stop_accepting` hook). Idempotent through [`Lifecycle`]. Serialised with
  /// a rebind so a restart and a shutdown can never interleave.
  pub async fn shutdown(&self, deadline: Duration) -> ShutdownOutcome {
    let _guard = self.restart.lock().await;
    self.stopped.store(true, Ordering::SeqCst);
    self.lifecycle.request_shutdown(deadline).await
  }

  /// Stops the current listener, binds `port`, and updates the live port the
  /// settings API reports. If the new bind fails the old port is rebound and
  /// a typed error says where RTWiki is still reachable.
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
    self.listener.stop(drain_timeout);
    match self.listener.start(port, self.router.clone()).await {
      Ok(bound) => {
        self.state.set_current_port(bound);
        log::info!("RTWiki backend listening on http://{}:{bound}", self.host());
        Ok(bound)
      }
      Err(err) => {
        let reason = err.to_string();
        match self.listener.start(old_port, self.router.clone()).await {
          Ok(bound) => {
            self.state.set_current_port(bound);
            Err(BackendError::RestartRefused {
              port,
              old_port: bound,
              reason,
            })
          }
          Err(rollback) => Err(BackendError::RestartFailed {
            port,
            old_port,
            reason,
            rollback: rollback.to_string(),
          }),
        }
      }
    }
  }
}

/// What happened when the listener was asked to bind.
enum BindOutcome {
  Bound(u16),
  InUse,
  Failed(std::io::Error),
}

/// Starts the embedded backend from executable-relative paths.
///
/// On every failure path the database worker is closed and the logger is
/// closed before returning, so a refused start leaves no open handle and no
/// clean-exit marker behind.
pub async fn start_backend(
  paths: &RuntimePaths,
  options: BackendOptions,
) -> Result<BackendStart, BackendError> {
  let host = options.host;
  let port = options.port;

  // 1. Running-copy probe before anything is created (`bootstrap.ts:287-345`).
  // Taken once: the lifecycle below reuses this result instead of probing
  // again after the database is open.
  let probe = startup::probe_existing_instance(&host, port);
  match &probe {
    ExistingInstanceProbe::Detected { url } => {
      log::info!("Existing RTWiki instance detected at {url}; not starting a second backend");
      return Ok(BackendStart::ExistingInstance { url: url.clone() });
    }
    ExistingInstanceProbe::OccupiedByOther { status } => {
      // Bun warns and continues; the bind below reports the clear error.
      log::warn!(
        "Port {port} is occupied by a different application (HTTP {status}); attempting to bind anyway"
      );
    }
    ExistingInstanceProbe::Free => {}
  }

  // 2. Writable portable directories. No AppData or cwd fallback exists: an
  // unwritable folder is a clear error, exactly as Bun's startup check.
  ensure_writable_dir(&paths.data_dir)?;
  ensure_writable_dir(&paths.log_dir)?;

  // 3. The one backend logger (logs/rtwiki.log, redacted, rotating).
  let logger = create_logger(paths.log_path.clone(), LoggerOptions::default());
  let redaction = PathRedactionContext {
    repo_root: None,
    exe_dir: Some(paths.exe_dir.clone()),
  };
  let fail = |logger: &SharedLogger, error: BackendError| -> BackendError {
    let message = crate::core::logging::sanitize_path_for_log(&error.to_string(), &redaction);
    logger.error(
      "Fatal startup failure",
      &[
        ("event", json!("startup_fatal")),
        ("error", json!(message)),
      ],
    );
    error
  };

  // The SPA must exist: serving an empty directory would show a bare 404 and
  // look like a broken install instead of naming the missing build.
  let index = paths.frontend_dist_dir.join("index.html");
  if !index.is_file() {
    let error = fail(&logger, BackendError::MissingWebAssets(index));
    logger.close();
    return Err(error);
  }

  // 4. The single-writer database worker (open, pragmas, migrations,
  // integrity check). The running-copy probe above ran first, before any
  // file was touched.
  let worker = match DbWorker::start(
    paths.database_path.clone(),
    paths.attachments_dir.clone(),
    logger.clone(),
  )
  .await
  {
    Ok(worker) => Arc::new(worker),
    Err(err) => {
      let error = fail(&logger, BackendError::Database(err.to_string()));
      logger.close();
      return Err(error);
    }
  };

  let config = create_config(
    &paths.exe_dir,
    CreateConfigOverrides {
      host: Some(host.clone()),
      port: Some(port),
    },
  );
  let state = Arc::new(AppState::new(
    config,
    paths.frontend_dist_dir.clone(),
    worker.clone(),
    logger.clone(),
  ));
  let router = build_router(state.clone());

  // 5. The Phase 8 lifecycle: maintenance, backup schedule, and the shutdown
  // sequence whose first stage drains the listener through this hook.
  let listener = Arc::new(ListenerControl::new(host.clone()));
  let stop_listener: StopAccepting = {
    let listener = listener.clone();
    Arc::new(move || {
      listener.stop(LISTENER_DRAIN_TIMEOUT);
      Ok(())
    })
  };
  let mut lifecycle_options =
    LifecycleOptions::new(paths.data_dir.clone(), worker.clone(), logger.clone(), host.clone(), port);
  lifecycle_options.schedule_check_interval = options.schedule_check_interval;
  lifecycle_options.schedule_kickoff = options.schedule_kickoff;
  lifecycle_options.stop_accepting = Some(stop_listener);
  lifecycle_options.existing_instance_probe = Some(probe);

  let lifecycle = match Lifecycle::start(lifecycle_options).await {
    Ok(StartupOutcome::Started { lifecycle, report }) => {
      logger.info(
        "Startup maintenance complete",
        &[
          ("event", json!("startup")),
          ("action", json!("maintenance_complete")),
          ("previousRunUnclean", json!(report.previous_run_unclean)),
          ("partialBackupsRemoved", json!(report.partial_backups_removed)),
          ("scheduleStarted", json!(report.schedule_started)),
        ],
      );
      lifecycle
    }
    Ok(StartupOutcome::ExistingInstance { url }) => {
      log::info!("Existing RTWiki instance detected at {url}; closing the opened database");
      let _ = worker.close(Duration::from_secs(5)).await;
      logger.close();
      return Ok(BackendStart::ExistingInstance { url });
    }
    Err(err) => {
      let error = fail(&logger, BackendError::Lifecycle(err.to_string()));
      let _ = worker.close(Duration::from_secs(5)).await;
      logger.close();
      return Err(error);
    }
  };

  // 6. Bind the listener only after every startup check passed.
  let bind = match listener.start(port, router.clone()).await {
    Ok(bound) => BindOutcome::Bound(bound),
    Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => BindOutcome::InUse,
    Err(err) => BindOutcome::Failed(err),
  };
  let bound_port = match bind {
    BindOutcome::Bound(bound) => bound,
    BindOutcome::InUse => {
      let error = fail(&logger, BackendError::PortInUse { port });
      let _ = lifecycle
        .request_shutdown(Lifecycle::default_shutdown_deadline())
        .await;
      return Err(error);
    }
    BindOutcome::Failed(err) => {
      let error = fail(&logger, BackendError::Listener(err.to_string()));
      let _ = lifecycle
        .request_shutdown(Lifecycle::default_shutdown_deadline())
        .await;
      return Err(error);
    }
  };

  // 7. All checks passed: the clean-exit marker may exist now
  // (`bootstrap.ts:635-639`).
  state.set_current_port(bound_port);
  lifecycle.mark_listener_ready();
  logger.info(
    "HTTP server listening",
    &[
      ("event", json!("startup")),
      ("host", json!(host)),
      ("port", json!(bound_port)),
    ],
  );

  Ok(BackendStart::Running(Arc::new(EmbeddedBackend {
    state,
    lifecycle,
    listener,
    router,
    restart: tokio::sync::Mutex::new(()),
    stopped: AtomicBool::new(false),
  })))
}

/// Creates `dir` and proves it is writable with a probe file that is removed
/// again. Any failure is a clear, non-fatal-to-diagnosis error message.
fn ensure_writable_dir(dir: &Path) -> Result<(), BackendError> {
  std::fs::create_dir_all(dir).map_err(|err| BackendError::Unwritable {
    path: dir.to_path_buf(),
    detail: err.to_string(),
  })?;
  let probe = dir.join(format!(".rtwiki-write-probe-{}", std::process::id()));
  match std::fs::write(&probe, b"") {
    Ok(()) => {
      let _ = std::fs::remove_file(&probe);
      Ok(())
    }
    Err(err) => Err(BackendError::Unwritable {
      path: dir.to_path_buf(),
      detail: err.to_string(),
    }),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn backend_mode_defaults_to_embedded_and_only_sidecar_rolls_back() {
    assert_eq!(BackendMode::from_env_value(None), BackendMode::Embedded);
    assert_eq!(BackendMode::from_env_value(Some("")), BackendMode::Embedded);
    assert_eq!(BackendMode::from_env_value(Some("rust")), BackendMode::Embedded);
    assert_eq!(
      BackendMode::from_env_value(Some("sidecar")),
      BackendMode::Sidecar
    );
    assert_eq!(
      BackendMode::from_env_value(Some("  SIDECAR ")),
      BackendMode::Sidecar
    );
    assert!(BackendMode::Sidecar.uses_sidecar());
    assert!(!BackendMode::Embedded.uses_sidecar());
  }

  #[test]
  fn unwritable_directory_is_reported_with_its_path() {
    // A file where the directory belongs makes create_dir_all fail.
    let base = std::env::temp_dir().join(format!(
      "rtwiki-writable-test-{}",
      uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&base).expect("base");
    let blocked = base.join("data");
    std::fs::write(&blocked, "not a directory").expect("file");
    let error = ensure_writable_dir(&blocked).expect_err("must refuse");
    match error {
      BackendError::Unwritable { path, .. } => assert_eq!(path, blocked),
      other => panic!("expected Unwritable, got {other}"),
    }
    let _ = std::fs::remove_dir_all(&base);
  }

  #[test]
  fn writable_directory_is_accepted_and_the_probe_is_removed() {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-writable-ok-{}",
      uuid::Uuid::new_v4()
    ));
    ensure_writable_dir(&dir).expect("writable");
    assert!(dir.is_dir());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
      .expect("read")
      .filter_map(Result::ok)
      .map(|entry| entry.file_name())
      .collect();
    assert!(leftovers.is_empty(), "probe file must be removed: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn port_in_use_message_is_buns_exact_text() {
    let message = BackendError::PortInUse { port: 8080 }.to_string();
    assert!(message.starts_with("Failed to start server: port 8080 is already in use."));
    assert!(message.contains("RTWiki.exe --port <other-port>"));
    assert!(message.contains("If another copy of RTWiki is already running, close it first."));
    assert!(message.ends_with("RTWiki has stopped."));
  }
}
