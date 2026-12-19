// Release builds must link as a Windows GUI app so no console window appears
// beside the main window. Debug builds keep the console for diagnostics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! RTWiki desktop entry point (ADR-060).
//!
//! Thin wrapper only: all shell and embedded-backend logic lives in the
//! `rtwiki_lib` library crate (`src/lib.rs`, with the backend under
//! `src/core`, `src/features`, `src/http` and `src/shell`) so integration
//! tests can exercise it in-process.

fn main() {
  // Phase 6 worker mode (plan §6.3): the same executable doubles as the
  // isolated parser worker. Checked before any Tauri/shell startup so a
  // worker invocation never opens a window, touches the database, or
  // binds a port — it reads one framed request from stdin, writes one
  // framed response to stdout, and exits (or is killed by the parent).
  if std::env::args().any(|arg| arg == rtwiki_lib::documents::worker::WORKER_FLAG) {
    std::process::exit(rtwiki_lib::documents::worker::run_worker());
  }
  rtwiki_lib::run();
}
