//! Bun server sidecar lifecycle (ADR-011).
//!
//! The shell spawns `RTWikiServer.exe --no-open --port <port>` from its own
//! directory with an explicit argument array (never a shell string), polls
//! `GET /health` over plain TCP until the server answers 200, and shuts it
//! down gracefully through the token-protected `/api/shutdown` endpoint with
//! a child-kill fallback. Raw TCP is used deliberately so this module needs
//! no HTTP client dependency.
//!
//! The listening port and window close behavior live in the SQLite `settings`
//! table owned by the RTWiki backend (Bun, or the embedded Rust backend after
//! the Phase 9 cutover). The shell reads them fresh at point of use
//! with a short busy timeout, falling back to the last-known in-memory value on
//! any failure (missing DB, mid-restore swap, busy, corrupt value). Window
//! geometry is the one setting the shell writes, best-effort.
//!
//! Ownership is a process relationship, not a file: the shell puts the sidecar
//! in a Windows Job Object with KILL_ON_JOB_CLOSE (see `job.rs`), so the OS
//! terminates the server when the shell exits. There are no owner markers or
//! handshake flags. Restart is a direct shell command that stops its own child
//! and spawns a new one. The shutdown token is fetched per launch from
//! `GET /api/shutdown/token` — it is held in memory only and never logged.

mod health;
mod process;
mod settings;

pub use health::{base_url, boot_timeout, health_ok};
#[cfg(test)]
pub use health::{HEALTH_CONNECT_TIMEOUT, IO_TIMEOUT_FOR_TEST};
#[allow(unused_imports)]
pub use health::wait_for_healthy;
pub use process::{open_in_browser, shutdown_sidecar, spawn_sidecar};
pub use settings::{
  close_behavior, read_setting, write_setting, CloseBehavior, DEFAULT_PORT,
  SETTINGS_KEY_WINDOW_GEOMETRY, SIDECAR_FILENAME,
};
#[cfg(test)]
pub use settings::{
  configured_port, database_path, read_setting_with_gate, write_setting_with_gate,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_SERVER_PORT,
};
#[allow(unused_imports)]
pub use settings::{DATABASE_FILENAME, SETTINGS_BUSY_TIMEOUT};

#[cfg(test)]
mod tests;
