//! Headless backend lifecycle (Phase 8 Round B) — the port of
//! `src/server/bootstrap.ts`'s startup order and
//! `src/server/shutdown-coordinator.ts`'s shutdown sequence, without Tauri.
//!
//! This module is the tested service; the Tauri wiring (listener bind,
//! window, tray, embedded backend startup) stays Phase 9. It deliberately has
//! no dependency on `tauri`, so `tests/lifecycle.rs` drives it directly.
//!
//! # Startup order
//!
//! Mirrors `bootstrap.ts` after the database is open:
//!
//! 1. Running-copy probe (`bootstrap.ts:287-345`): if another RTWiki answers
//!    `/health`, start nothing and return its URL; if another application
//!    holds the port, warn and continue.
//! 2. Runtime directories: `data/`, `data/attachments/`, `data/backups/`
//!    (`bootstrap.ts:352-356`; the DB worker already created `data/`).
//! 3. A leftover `clean-exit` marker means the previous run crashed:
//!    report it once, then clear it (`bootstrap.ts:364-373`). Checked only
//!    after the running-copy probe.
//! 4. Sweep leftover backup `.partial` files
//!    ([`sweep_partial_backups`], `bootstrap.ts:470-475`).
//! 5. Recovery prune then trashed-attachment purge, in one guarded step,
//!    prune first so the purge's condition (c) sees only retained revisions
//!    (`bootstrap.ts:477-504`).
//! 6. Unreferenced-attachment reclaim (`bootstrap.ts:506-540`). Steps 5 and 6
//!    report rather than abort startup.
//! 7. Start the backup schedule (`bootstrap.ts:545-554`).
//!
//! The clean-exit marker is **not** created by [`Lifecycle::start`]: Bun
//! creates it only after the HTTP server is healthy
//! (`bootstrap.ts:635-639`). In this headless backend there is no listener
//! yet, so the caller invokes [`Lifecycle::mark_listener_ready`] once one is
//! bound (Phase 9). That is the only marker-creation path, which is what
//! makes "created only after the checks pass" structural.
//!
//! # Shutdown order
//!
//! Strict, from `shutdown-coordinator.ts:30-37, 89-158`:
//!
//! 1. stop the backup schedule, then stop accepting HTTP work and drain
//!    (the listener drain is the injected `stop_accepting` closure;
//!    `bootstrap.ts:556-572`);
//! 2. full save into the main file (`wal_checkpoint(TRUNCATE)`), busy
//!    reported as failure but close still proceeds;
//! 3. close SQLite;
//! 4. remove the clean-exit marker;
//! 5. log completion;
//! 6. close the logger.
//!
//! The whole sequence is bounded by the caller's deadline and idempotent:
//! repeated requests return the same outcome and log once.

mod shutdown;
mod start;
mod types;

pub use types::{
  FlushShellSettings, Lifecycle, LifecycleOptions, ShutdownOutcome, ShutdownStage, StartupOutcome,
  StartupReport, StopAccepting,
};
