//! Shared test helpers (plan Phase 2 task 12): unique temp directories
//! per test via `std::env::temp_dir` + uuid, with best-effort cleanup.
//!
//! Included from integration tests with `mod common;`.

use std::path::{Path, PathBuf};

use rtwiki_lib::core::logging::{create_console_logger, SharedLogger};

/// A unique temporary directory, removed (best-effort) on drop.
pub struct TempDir {
  path: PathBuf,
}

impl TempDir {
  pub fn new() -> Self {
    let path = std::env::temp_dir().join(format!("rtwiki-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).expect("create unique temp dir");
    Self { path }
  }

  pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
    self.path.join(relative)
  }
}

impl Default for TempDir {
  fn default() -> Self {
    Self::new()
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    // Best-effort: a leaked DB handle on Windows can make removal fail;
    // the unique name means a leftover never affects another test.
    let _ = std::fs::remove_dir_all(&self.path);
  }
}

/// Console logger for tests: JSONL to stdout (captured by the test
/// harness), no filesystem side effects.
///
/// Each integration-test target compiles its own copy of this module, so
/// targets that never log see this helper as dead code; it is used by most
/// of the others.
#[allow(dead_code)]
pub fn test_logger() -> SharedLogger {
  create_console_logger()
}

