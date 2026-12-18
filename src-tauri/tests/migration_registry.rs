//! Phase 2 hardening, Group D (finding 9): the required-migration list is
//! built locally per run and published once through a `OnceLock`, so
//! concurrent runs cannot observe or clear each other's progress and no
//! partial list is ever visible.
//!
//! This is its own integration-test target on purpose: the published list
//! is process-wide and write-once, so only a fresh process can observe the
//! empty pre-run value.

#[path = "common/mod.rs"]
mod common;

use common::TempDir;
use rtwiki_lib::core::db::migrations::{required_migration_names, run_migrations};
use rtwiki_lib::core::db::pragmas::apply_pragmas;
use rtwiki_lib::core::logging::{LogContext, Logger};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// The exact 17 migration names, in application order. This is the
/// test's expectation; the production required list is derived from the
/// migration calls themselves.
const EXPECTED_MIGRATIONS: [&str; 17] = [
  "001_create_pages",
  "002_add_page_type",
  "003_page_hierarchy",
  "004_page_links",
  "005_schedule",
  "006_attachments",
  "007_attachment_blobs",
  "008_drop_stored_name",
  "009_document_attachments",
  "010_mindmap_pages_to_diagram",
  "011_signatureless_attachment_bytes",
  "012_create_settings",
  "013_create_import_sources",
  "014_soft_delete_attachments",
  "015_recovery_data",
  "016_note_identity",
  "017_template_snippet_flags",
];

/// Blocks migration threads on a log call until the test has sampled the
/// published list, so the sample is provably taken while a run is in
/// flight (the first log happens after 001 has been recorded locally).
#[derive(Default)]
struct GateLogger {
  gate: Mutex<Gate>,
  changed: Condvar,
}

#[derive(Default)]
struct Gate {
  waiting: usize,
  released: bool,
}

impl GateLogger {
  fn block_until_released(&self) {
    let mut gate = self.gate.lock().expect("gate lock");
    if gate.released {
      return;
    }
    gate.waiting += 1;
    self.changed.notify_all();
    while !gate.released {
      gate = self.changed.wait(gate).expect("gate wait");
    }
  }

  /// Waits (bounded) for a migration thread to block in a log call,
  /// samples the published list, then releases every waiter.
  fn sample_mid_run_and_release(&self) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut gate = self.gate.lock().expect("gate lock");
    while gate.waiting == 0 {
      let now = Instant::now();
      assert!(now < deadline, "no migration reached the gate within 60s");
      let (next, _) = self
        .changed
        .wait_timeout(gate, deadline - now)
        .expect("gate wait");
      gate = next;
    }
    let observed = required_migration_names();
    gate.released = true;
    self.changed.notify_all();
    observed
  }
}

impl Logger for GateLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {
    self.block_until_released();
  }
  fn warn(&self, _message: &str, _context: LogContext<'_>) {
    self.block_until_released();
  }
  fn error(&self, _message: &str, _context: LogContext<'_>) {
    self.block_until_released();
  }
}

fn db_and_attachments(temp: &TempDir) -> (PathBuf, PathBuf) {
  let db_path = temp.join("data/rtwiki.sqlite");
  let attachments_dir = temp.join("data/attachments");
  std::fs::create_dir_all(db_path.parent().expect("db parent")).expect("create data dir");
  std::fs::create_dir_all(&attachments_dir).expect("create attachments dir");
  (db_path, attachments_dir)
}

fn run_one(db_path: &Path, attachments_dir: &Path, logger: &dyn Logger) -> Vec<String> {
  let mut conn = Connection::open(db_path).expect("open temp database");
  apply_pragmas(&conn).expect("apply startup pragmas");
  let names = run_migrations(&mut conn, attachments_dir, logger).expect("migrations complete");
  drop(conn);
  names
}

#[test]
fn concurrent_runs_publish_one_complete_list_and_never_a_partial_one() {
  let temp_a = TempDir::new();
  let temp_b = TempDir::new();
  let (db_a, attachments_a) = db_and_attachments(&temp_a);
  let (db_b, attachments_b) = db_and_attachments(&temp_b);
  let logger = GateLogger::default();

  let (names_a, names_b) = std::thread::scope(|scope| {
    let run_a = scope.spawn(|| run_one(&db_a, &attachments_a, &logger));
    let run_b = scope.spawn(|| run_one(&db_b, &attachments_b, &logger));

    let observed = logger.sample_mid_run_and_release();
    // Neither run can complete while blocked at the gate, so nothing has
    // been published yet in this process: a partial list would mean the
    // run is publishing its progress, which is exactly what must not
    // happen.
    assert!(
      observed.is_empty(),
      "mid-run reader must see the empty pre-run value, never a partial list; saw {observed:?}"
    );

    (
      run_a.join().expect("run A finished"),
      run_b.join().expect("run B finished"),
    )
  });

  assert_eq!(names_a, EXPECTED_MIGRATIONS.to_vec(), "run A result");
  assert_eq!(names_b, EXPECTED_MIGRATIONS.to_vec(), "run B result");
  assert_eq!(
    required_migration_names(),
    EXPECTED_MIGRATIONS.to_vec(),
    "one complete canonical list published for the process"
  );
}
