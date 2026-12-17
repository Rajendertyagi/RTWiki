//! Phase 8 cross-version backup/restore interoperability (plan §4.7,
//! Phase 8 task 4): the old Bun implementation and the new Rust one exchange
//! real backups in both directions.
//!
//! - Bun creates a backup with the production `createBackup` on the Rust-made
//!   database; Rust validates and restores it; the restored database holds
//!   every row (pages, revisions, operation log, links, settings, schedule,
//!   attachment BLOBs, import provenance).
//! - Rust creates a backup; Bun validates and restores it with the production
//!   `validateBackupFile`/`performRestore`; the restored database holds every
//!   row.
//!
//! The Bun half is `scripts/verification/backup-interop.ts`, run with
//! `bun run` (Bun must be on PATH, as the shell's existing cross-build test
//! already requires). Each direction also asserts that Bun recognises the
//! Rust schema: required and present migration sets agree in both directions,
//! so no spurious migration is applied.

#[path = "../common/mod.rs"]
mod common;

mod helpers;
mod interop;

use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::features::backup::{create_backup, perform_restore, BackupOutcome, BackupSlot};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The tables the fingerprint compares. Kept in step with
/// `scripts/verification/backup-interop.ts`.
const TABLES: [&str; 11] = [
  "pages",
  "page_revisions",
  "operation_log",
  "page_links",
  "settings",
  "schedule_entries",
  "schedule_presets",
  "reminders",
  "attachments",
  "import_sources",
  "search_index",
];

fn test_guard() -> std::sync::MutexGuard<'static, ()> {
  static GUARD: Mutex<()> = Mutex::new(());
  GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Logger / fixture
// ---------------------------------------------------------------------------

struct SilentLogger;

impl Logger for SilentLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

fn logger() -> SharedLogger {
  Arc::new(SilentLogger)
}

struct Fixture {
  base: PathBuf,
  worker: Arc<DbWorker>,
  _temp: common::TempDir,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(&base).expect("app base");
  let worker = Arc::new(
    DbWorker::start_blocking(
      base.join("data").join("rtwiki.sqlite"),
      base.join("data").join("attachments"),
      logger(),
    )
    .expect("db worker starts"),
  );
  Fixture {
    base,
    worker,
    _temp: temp,
  }
}

impl Fixture {
  fn data_dir(&self) -> PathBuf {
    self.base.join("data")
  }

  fn database_path(&self) -> PathBuf {
    self.data_dir().join("rtwiki.sqlite")
  }

  fn backup_path(&self) -> PathBuf {
    self.data_dir().join("backups").join("rtwiki-backup-daily")
  }
}
