use crate::core::config::SHUTDOWN_DRAIN_TIMEOUT_MS;
use std::time::Duration;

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
