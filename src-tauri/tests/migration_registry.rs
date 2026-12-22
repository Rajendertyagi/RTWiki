//! H1: the required-migration list is one authoritative constant in
//! `core/db/migrations`, readable before any run. A reader at any moment -
//! including while two migration runs are in flight - sees the same complete
//! list, never an empty pre-run value and never a partial one.
//!
//! The production list is not duplicated here: the test compares a mid-run
//! sample with the final value, and the runner itself refuses any call that
//! drifts from the list.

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

/// Blocks migration threads on a log call until the test has sampled the
/// required list, so the sample is provably taken while a run is in flight.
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

  /// Waits (bounded) for a migration thread to block in a log call, samples
  /// the required list, then releases every waiter.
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
fn concurrent_runs_see_one_complete_list_and_never_a_partial_one() {
  let temp_a = TempDir::new();
  let temp_b = TempDir::new();
  let (db_a, attachments_a) = db_and_attachments(&temp_a);
  let (db_b, attachments_b) = db_and_attachments(&temp_b);
  let logger = GateLogger::default();

  let (names_a, names_b, mid_run) = std::thread::scope(|scope| {
    let run_a = scope.spawn(|| run_one(&db_a, &attachments_a, &logger));
    let run_b = scope.spawn(|| run_one(&db_b, &attachments_b, &logger));

    let observed = logger.sample_mid_run_and_release();
    (
      run_a.join().expect("run A finished"),
      run_b.join().expect("run B finished"),
      observed,
    )
  });

  // Readable while a run is in flight, and already the whole list.
  assert!(!mid_run.is_empty(), "a mid-run reader sees the full list");
  assert_eq!(mid_run, required_migration_names(), "mid-run == final");
  assert_eq!(names_a, mid_run, "run A completes the same list");
  assert_eq!(names_b, mid_run, "run B completes the same list");
}
