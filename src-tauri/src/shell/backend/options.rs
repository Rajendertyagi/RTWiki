use crate::core::config::{DEFAULT_HOST, DEFAULT_PORT};
use crate::core::shutdown_intent::ShutdownIntent;
use crate::core::state::DesktopSettingsObserver;
use crate::documents::worker::ParserWorkerPool;
use crate::features::backup::RestoreFileOps;
use crate::shell::lifecycle::{FlushShellSettings, StartupRecoveryGate};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Fallible parser-pool initializer used during backend startup (`F4`).
pub type ParserPoolInit = Arc<dyn Fn() -> Result<Arc<ParserWorkerPool>, String> + Send + Sync>;

/// Options for [`start_backend`]. Schedule intervals default to the production
/// values inside [`Lifecycle`]; tests pass long ones.
#[derive(Clone)]
pub struct BackendOptions {
  pub host: String,
  pub port: u16,
  /// When `true`, [`start_backend`] resolves the configured port from the
  /// database's `settings` table (falling back to `port`) inside its scoped
  /// startup inspection session before probing for an existing instance or
  /// binding the listener (`H02`). When `false`, `port` is treated as an
  /// explicit override.
  pub resolve_port_from_db: bool,
  pub schedule_check_interval: Option<Duration>,
  pub schedule_kickoff: Option<Duration>,
  /// The shell's final settings write barrier, awaited during shutdown before
  /// the database closes. `None` in headless tests.
  pub flush_shell_settings: Option<FlushShellSettings>,
  /// The shell's observer for a successful `PUT /api/settings/desktop`, so its
  /// in-memory close-behaviour cache never lags the stored value.
  pub desktop_settings_observer: Option<DesktopSettingsObserver>,
  /// Shared upgrade-only shutdown intent owned by `ShellState` (`GC-H4`).
  pub shutdown_intent: Option<Arc<ShutdownIntent>>,
  /// Shared startup-recovery gate for `Pending(StartupRecovery)` deferral.
  pub startup_recovery: Option<Arc<StartupRecoveryGate>>,
  /// Optional fallible parser-pool initializer (defaults to
  /// `ParserWorkerPool::try_new(DEFAULT_PARSER_WORKER_CONCURRENCY)`).
  pub parser_pool_init: Option<ParserPoolInit>,
  /// Optional restore file-operation implementation (defaults to
  /// `RealRestoreFileOps`).
  pub restore_file_ops: Option<Arc<dyn RestoreFileOps>>,
}

impl Default for BackendOptions {
  fn default() -> Self {
    Self {
      host: DEFAULT_HOST.to_string(),
      port: DEFAULT_PORT,
      resolve_port_from_db: false,
      schedule_check_interval: None,
      schedule_kickoff: None,
      flush_shell_settings: None,
      desktop_settings_observer: None,
      shutdown_intent: None,
      startup_recovery: None,
      parser_pool_init: None,
      restore_file_ops: None,
    }
  }
}

// The shell hooks are trait objects without `Debug`: report whether each is
// installed instead of trying to print the closure.
impl std::fmt::Debug for BackendOptions {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("BackendOptions")
      .field("host", &self.host)
      .field("port", &self.port)
      .field("resolve_port_from_db", &self.resolve_port_from_db)
      .field("schedule_check_interval", &self.schedule_check_interval)
      .field("schedule_kickoff", &self.schedule_kickoff)
      .field("flush_shell_settings", &self.flush_shell_settings.is_some())
      .field(
        "desktop_settings_observer",
        &self.desktop_settings_observer.is_some(),
      )
      .field("shutdown_intent", &self.shutdown_intent.is_some())
      .field("startup_recovery", &self.startup_recovery.is_some())
      .field("parser_pool_init", &self.parser_pool_init.is_some())
      .field("restore_file_ops", &self.restore_file_ops.is_some())
      .finish()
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
  #[error("{0}")]
  InterruptedRestore(String),
  #[error("{0}")]
  Message(String),
}
