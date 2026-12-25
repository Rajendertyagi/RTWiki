//! Phase 8 Round B lifecycle tests: markers, the running-copy decision, the
//! startup maintenance order and the bounded idempotent shutdown.
//!
//! The lifecycle service is headless (`rtwiki_lib::shell::lifecycle`), so
//! these tests drive it directly: no Tauri, no window, no listener. The one
//! listener used is a raw TCP health responder for the running-copy probe.

#[path = "../common/mod.rs"]
mod common;

mod crash;
mod maintenance;
mod paths;
mod shutdown;
mod startup;

use rtwiki_lib::core::config::{runtime_paths_for_exe_path, CLEAN_EXIT_MARKER_FILENAME};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::core::shutdown_intent::ShutdownAction;
use rtwiki_lib::features::backup::{partial_path_for, BackupGate, BackupSlot, RestoreGate};
use rtwiki_lib::shell::lifecycle::{
  Lifecycle, LifecycleOptions, ListenerStopResult, PendingReason, ShutdownExitClass, ShutdownState,
  ShutdownWait, StartupOutcome,
};
use rtwiki_lib::shell::markers;
use rtwiki_lib::shell::startup::{self as shell_startup, ExistingInstanceProbe, StartupDecision};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TEST_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Logger
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RecordingLogger {
  /// Each line with the instant it was written, so a test can measure a stage
  /// that has no other observable boundary (the gate wait before the close).
  lines: Arc<Mutex<Vec<(Instant, String)>>>,
}

impl RecordingLogger {
  fn push(&self, level: &str, message: &str, context: LogContext<'_>) {
    let event = context
      .iter()
      .find(|(key, _)| *key == "event")
      .and_then(|(_, value)| value.as_str())
      .unwrap_or("");
    let step = context
      .iter()
      .find(|(key, _)| *key == "step")
      .and_then(|(_, value)| value.as_str())
      .unwrap_or("");
    // Delimited so a test can match one field exactly: `|shutdown|` is the
    // "Shutting down" event and cannot be confused with `|shutdown_requested|`.
    self
      .lines
      .lock()
      .expect("log lock")
      .push((Instant::now(), format!("{level}|{event}|{step}|{message}")));
  }

  fn lines(&self) -> Vec<String> {
    self
      .lines
      .lock()
      .expect("log lock")
      .iter()
      .map(|(_, line)| line.clone())
      .collect()
  }

  /// When the first line containing `needle` was written.
  #[allow(dead_code)]
  fn at(&self, needle: &str) -> Option<Instant> {
    self
      .lines
      .lock()
      .expect("log lock")
      .iter()
      .find(|(_, line)| line.contains(needle))
      .map(|(at, _)| *at)
  }

  fn position(&self, needle: &str) -> Option<usize> {
    self.lines().iter().position(|line| line.contains(needle))
  }

  fn count(&self, needle: &str) -> usize {
    self
      .lines()
      .iter()
      .filter(|line| line.contains(needle))
      .count()
  }
}

impl Logger for RecordingLogger {
  fn info(&self, message: &str, context: LogContext<'_>) {
    self.push("info", message, context);
  }
  fn warn(&self, message: &str, context: LogContext<'_>) {
    self.push("warn", message, context);
  }
  fn error(&self, message: &str, context: LogContext<'_>) {
    self.push("error", message, context);
  }
  fn close(&self) {
    self
      .lines
      .lock()
      .expect("log lock")
      .push((Instant::now(), "info|logger_closed||".to_string()));
  }
}

fn shared_logger(logger: &RecordingLogger) -> SharedLogger {
  Arc::new(logger.clone())
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct Fixture {
  base: PathBuf,
  worker: Arc<DbWorker>,
  logger: RecordingLogger,
  _temp: common::TempDir,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(base.join("data")).expect("data dir");
  let logger = RecordingLogger::default();
  let worker = Arc::new(
    DbWorker::start_blocking(
      base.join("data").join("rtwiki.sqlite"),
      base.join("data").join("attachments"),
      shared_logger(&logger),
    )
    .expect("db worker starts"),
  );
  Fixture {
    base,
    worker,
    logger,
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

  fn marker(&self) -> PathBuf {
    self.data_dir().join(CLEAN_EXIT_MARKER_FILENAME)
  }

  fn options(&self, port: u16) -> LifecycleOptions {
    let mut options = LifecycleOptions::new(
      self.data_dir(),
      self.worker.clone(),
      shared_logger(&self.logger),
      "127.0.0.1",
      port,
    );
    // Isolate each test from the process-wide gates while explicitly pairing
    // the backup and restore gates for the `R3` restore fence.
    let restore_gate = RestoreGate::new();
    options.backup_gate = Some(BackupGate::with_restore_gate(restore_gate.clone()));
    options.restore_gate = Some(restore_gate);
    options
  }
}

async fn insert_page(worker: &DbWorker, id: &'static str, title: &'static str) {
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
         VALUES (?1, ?2, 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
        rusqlite::params![id, title],
      )?;
      Ok(())
    })
    .await
    .expect("seed page");
}

async fn page_count(worker: &DbWorker) -> i64 {
  worker
    .submit(|conn| Ok(conn.query_row("SELECT count(*) FROM pages", [], |row| row.get(0))?))
    .await
    .expect("count")
}

/// A port nothing is listening on: bind, read, release.
fn free_port() -> u16 {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
  let port = listener.local_addr().expect("addr").port();
  drop(listener);
  port
}

/// A raw one-shot HTTP responder, so the probe talks to a real socket
/// without a listener in the product.
fn serve_once(status: &'static str, body: &'static str) -> (u16, std::thread::JoinHandle<()>) {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
  let port = listener.local_addr().expect("addr").port();
  let handle = std::thread::spawn(move || {
    let (mut stream, _) = listener.accept().expect("accept");
    let mut request = [0u8; 2048];
    let _ = stream.read(&mut request);
    let response = format!(
      "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
      body.len()
    );
    let _ = stream.write_all(response.as_bytes());
  });
  (port, handle)
}

// ---------------------------------------------------------------------------
// Running-copy detection
// ---------------------------------------------------------------------------
