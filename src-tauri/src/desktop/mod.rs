//! Desktop shell modules (ADR-011): the Tauri window, tray, close lifecycle,
//! the shell's own log file and the in-memory close-behaviour value, split out
//! of the crate root.
//!
//! This module is private to the crate root. Each submodule is re-exported
//! here so `lib.rs` keeps its original unqualified paths (`ShellState`,
//! `graceful_shutdown`, `start_server`, ...).

mod backend;
pub(crate) mod backend_lifecycle;
pub(crate) mod close_request;
mod health;
mod lifecycle;
mod logging;
pub(crate) mod navigation;
mod panic_hook;
mod recovery;
pub(crate) mod restore_ipc;
mod settings;
mod state;
mod tray;
mod window;

pub(crate) use backend::*;
pub(crate) use lifecycle::*;
pub(crate) use logging::*;
pub(crate) use panic_hook::*;
pub(crate) use settings::*;
pub(crate) use state::*;
pub(crate) use tray::*;
pub(crate) use window::*;
