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
//!   4. restore leftovers   a missing live DB with a preserved copy refuses (never an empty wiki)
//!   5. DbWorker             open -> pragmas -> migrations -> integrity check
//!   6. Lifecycle::start     unclean report, sweep, recovery, reclaim, schedule
//!   7. listener bind        loopback host:port (occupied -> Bun's port message)
//!   8. mark_listener_ready  data/clean-exit is created only after the bind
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

mod embedded;
mod listener;
mod mode;
mod options;
mod start;

pub use embedded::{BackendStart, EmbeddedBackend};
pub use mode::{BackendMode, BACKEND_MODE_ENV, BACKEND_MODE_SIDECAR, LISTENER_DRAIN_TIMEOUT};
pub use options::{BackendError, BackendOptions};
pub use start::start_backend;

#[cfg(test)]
mod tests;
