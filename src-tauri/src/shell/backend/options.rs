use crate::core::config::{DEFAULT_HOST, DEFAULT_PORT};
use std::path::PathBuf;
use std::time::Duration;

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
  InterruptedRestore(String),
  #[error("{0}")]
  Message(String),
}

