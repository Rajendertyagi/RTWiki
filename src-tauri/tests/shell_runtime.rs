//! Verifies that `install_shell_runtime()` is idempotent when called twice.
//!
//! This target is deliberately one test: `tauri::async_runtime::set` writes to
//! Tauri's process-wide `OnceCell` and panics if any sibling test in the same
//! process has already initialized Tauri's default async runtime via
//! `tauri::async_runtime::spawn` or `block_on`.

#[test]
fn installing_the_shell_runtime_twice_is_a_no_op() {
  // Tauri panics when its async runtime is set a second time; the
  // once-initialised block must make the second call return the existing
  // runtime instead of calling the setter again.
  rtwiki_lib::install_shell_runtime();
  rtwiki_lib::install_shell_runtime();
}
