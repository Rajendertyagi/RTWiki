//! Backend lifecycle pieces the desktop shell drives (plan §2.2 `shell/`).
//!
//! | Module | Port of |
//! |---|---|
//! | [`browser_mode`] | `--browser` / `--no-open` launch decisions (`index.ts`, `bootstrap.ts:644-654`) |
//! | [`cli`] | the shell's command-line flags (moved out of the Phase 1 spike) |
//! | [`backend`] | the embedded Axum runtime: `bootstrap.ts` listener bind + in-process rebind |
//! | [`markers`] | the `clean-exit` marker half of `src/server/bootstrap.ts` |
//! | [`startup`] | the running-copy probe and the read-only port probe (`bootstrap.ts`) |
//! | [`lifecycle`] | `bootstrap.ts` startup order + `shutdown-coordinator.ts` |
//!
//! Everything here is headless and Tauri-free so `src-tauri/tests/` can drive
//! it in-process; the window, tray and single-instance wiring stays in
//! `src-tauri/src/lib.rs`.

pub mod backend;
pub mod browser_mode;
pub mod cli;
pub mod lifecycle;
pub mod markers;
pub mod startup;
