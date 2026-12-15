// Release builds must link as a Windows GUI app so no console window appears
// beside the main window. Debug builds keep the console for diagnostics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! RTWiki desktop entry point (Phase 1 spike, ADR-060).
//!
//! Thin wrapper only: all shell and embedded-backend logic lives in the
//! `rtwiki_lib` library crate (`src/lib.rs` + `src/spike.rs`) so integration
//! tests can exercise the router in-process.

fn main() {
  rtwiki_lib::run();
}
