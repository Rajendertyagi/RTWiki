//! Phase 8 Round B lifecycle tests: markers, the running-copy decision, the
//! startup maintenance order and the bounded idempotent shutdown.
//!
//! The lifecycle service is headless (`rtwiki_lib::shell::lifecycle`), so
//! these tests drive it directly: no Tauri, no window, no listener. The one
//! listener used is a raw TCP health responder for the running-copy probe.

mod common;

use rtwiki_lib::core::config::{
  runtime_paths_for_exe_path, CLEAN_EXIT_MARKER_FILENAME,
};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::features::backup::partial_path_for;
use rtwiki_lib::features::backup::BackupSlot;
use rtwiki_lib::shell::lifecycle::{
  Lifecycle, LifecycleOptions, ShutdownOutcome, ShutdownStage, StartupOutcome,
};
use rtwiki_lib::shell::markers;
use rtwiki_lib::shell::startup::{self, ExistingInstanceProbe, StartupDecision};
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
  lines: Arc<Mutex<Vec<String>>>,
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
      .push(format!("{level}|{event}|{step}|{message}"));
  }

  fn lines(&self) -> Vec<String> {
    self.lines.lock().expect("log lock").clone()
  }

  fn position(&self, needle: &str) -> Option<usize> {
    self.lines().iter().position(|line| line.contains(needle))
  }

  fn count(&self, needle: &str) -> usize {
    self.lines().iter().filter(|line| line.contains(needle)).count()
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
      .push("info|logger_closed||".to_string());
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
    LifecycleOptions::new(
      self.data_dir(),
      self.worker.clone(),
      shared_logger(&self.logger),
      "127.0.0.1",
      port,
    )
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

#[tokio::test]
async fn a_second_instance_detects_the_first_through_health_and_starts_nothing() {
  let fx = make_fixture();
  let (port, server) = serve_once(
    "200 OK",
    r#"{"status":"ok","app":"RTWiki","version":"0.1.0"}"#,
  );
  let outcome = Lifecycle::start(fx.options(port)).await.expect("start");
  server.join().expect("health responder");
  match outcome {
    StartupOutcome::ExistingInstance { url } => {
      assert_eq!(url, format!("http://127.0.0.1:{port}/"));
    }
    StartupOutcome::Started { .. } => panic!("a second instance must not start"),
  }
  assert!(!fx.marker().exists(), "nothing is created when exiting");
  assert_eq!(fx.logger.count("|single_instance|"), 2);
}

#[tokio::test]
async fn a_precomputed_probe_is_reused_instead_of_probing_again() {
  let fx = make_fixture();
  // Nothing listens on this port: only the supplied probe can say RTWiki is
  // there. If Lifecycle::start probed again it would see Free and start.
  let port = free_port();
  let mut options = fx.options(port);
  options.existing_instance_probe = Some(ExistingInstanceProbe::Detected {
    url: format!("http://127.0.0.1:{port}/"),
  });
  let outcome = Lifecycle::start(options).await.expect("start");
  match outcome {
    StartupOutcome::ExistingInstance { url } => {
      assert_eq!(url, format!("http://127.0.0.1:{port}/"));
    }
    StartupOutcome::Started { .. } => panic!("the supplied probe must be reused"),
  }
}

#[tokio::test]
async fn a_port_held_by_another_application_warns_and_continues() {
  let fx = make_fixture();
  let (port, server) = serve_once("418 I'm a teapot", r#"{"app":"Something else"}"#);
  let outcome = Lifecycle::start(fx.options(port)).await.expect("start");
  server.join().expect("responder");
  assert!(matches!(outcome, StartupOutcome::Started { .. }));
  assert!(fx
    .logger
    .lines()
    .iter()
    .any(|line| line.contains("warn|single_instance|") && line.contains("Port occupied")));
}

#[tokio::test]
async fn a_free_port_continues_to_start() {
  let fx = make_fixture();
  let probe = startup::probe_existing_instance("127.0.0.1", free_port());
  assert_eq!(probe, ExistingInstanceProbe::Free);
  assert_eq!(startup::decide_startup(&probe), StartupDecision::Continue);
  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  assert!(matches!(outcome, StartupOutcome::Started { .. }));
}

// ---------------------------------------------------------------------------
// Markers and startup order
// ---------------------------------------------------------------------------

/// Seeds one row for each startup pass to act on: an expired operation and
/// revision (prune), an expired trashed attachment nothing references
/// (purge), and an old living attachment nothing references (reclaim).
async fn seed_expired_data(worker: &DbWorker) {
  worker
    .submit(|conn| {
      conn.execute_batch(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position)
         VALUES ('p-retention', 'Retention', 'body text', 'rich', NULL, 0);
         INSERT INTO operation_log (id, operation_kind, target_page_id, status, created_at)
         VALUES ('op-old', 'page.update', 'p-retention', 'applied', '2000-01-01T00:00:00.000Z');
         INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, capture_kind, captured_at, created_at)
         VALUES ('r-new', 'p-retention', 2, 'Retention', 'body text', 'rich', NULL, 0, 'update', '2026-12-16T00:00:00.000Z', '2026-12-16T00:00:00.000Z');
         INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, capture_kind, captured_at, created_at)
         VALUES ('r-old', 'p-retention', 1, 'Retention', 'body text', 'rich', NULL, 0, 'update', '2000-01-01T00:00:00.000Z', '2000-01-01T00:00:00.000Z');
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, deleted_at)
         VALUES ('trash1', 'image/png', 4, 't.png', 'c1', '2000-01-01T00:00:00.000Z', x'01020304', 1, 'image', '2000-01-01T00:00:00.000Z');
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, deleted_at)
         VALUES ('orphan1', 'image/png', 4, 'o.png', 'c2', '2000-01-01T00:00:00.000Z', x'05060708', 1, 'image', NULL);",
      )?;
      Ok(())
    })
    .await
    .expect("seed expired data");
}

#[tokio::test]
async fn startup_runs_sweep_recovery_reclaim_schedule_in_order_and_creates_no_marker() {
  let fx = make_fixture();
  std::fs::create_dir_all(fx.data_dir().join("backups")).expect("backups");
  std::fs::write(
    partial_path_for(&fx.data_dir(), BackupSlot::Daily),
    "left from a crash",
  )
  .expect("partial");
  seed_expired_data(&fx.worker).await;

  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  let StartupOutcome::Started { lifecycle, report } = outcome else {
    panic!("expected a started lifecycle");
  };
  assert_eq!(report.partial_backups_removed, 1);
  // Each pass really ran, in the documented pairing: prune before purge.
  assert_eq!(report.operations_pruned, 1);
  assert_eq!(report.revisions_pruned, 1);
  assert_eq!(report.trashed_attachments_purged, 1);
  assert_eq!(report.attachments_reclaimed, 1);
  assert!(report.schedule_started);
  assert!(!report.recovery_failed);
  assert!(!report.reclaim_failed);
  assert!(!report.previous_run_unclean);

  let surviving: Vec<String> = fx
    .worker
    .submit(|conn| {
      let mut stmt = conn.prepare("SELECT id FROM attachments ORDER BY id")?;
      let rows = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
      Ok(rows)
    })
    .await
    .expect("attachments");
  assert_eq!(surviving, Vec::<String>::new(), "purge and reclaim both acted");
  let old_revision_gone: i64 = fx
    .worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT count(*) FROM page_revisions WHERE id = 'r-old'",
        [],
        |row| row.get(0),
      )?)
    })
    .await
    .expect("revision count");
  assert_eq!(old_revision_gone, 0, "the expired revision was pruned");

  // The documented order is the executed order.
  let order = ["sweep_partial_backups", "recovery_prune", "reclaim_attachments", "backup_schedule"];
  let positions: Vec<usize> = order
    .iter()
    .map(|step| {
      fx
        .logger
        .position(step)
        .unwrap_or_else(|| panic!("step {step} not logged: {:?}", fx.logger.lines()))
    })
    .collect();
  assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{positions:?}");

  // Bun creates the clean-exit marker only after the server is healthy; the
  // headless lifecycle has no listener, so start() must not create it.
  assert!(!fx.marker().exists());
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());
  assert_eq!(fx.logger.count("|server_healthy|"), 1);
}

#[tokio::test]
async fn an_unclean_previous_run_is_reported_once_then_cleared() {
  let fx = make_fixture();
  markers::create_clean_exit_marker(&fx.data_dir());
  assert!(markers::previous_run_was_unclean(&fx.data_dir()));

  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(report.previous_run_unclean);
  assert!(!fx.marker().exists(), "reported once, then cleared");
  assert_eq!(fx.logger.count("|startup_unclean_previous_run|"), 1);

  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start again");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(!report.previous_run_unclean, "not repeated by the next start");
}

#[tokio::test]
async fn a_failed_startup_directory_check_aborts_before_the_marker_can_be_created() {
  let fx = make_fixture();
  // A file where the backups directory belongs makes readdir fail.
  std::fs::write(fx.data_dir().join("backups"), "not a directory").expect("backups as file");
  let error = Lifecycle::start(fx.options(free_port()))
    .await
    .expect_err("sweep failure aborts startup");
  assert!(error.to_string().contains("io error"), "{error}");
  assert!(!fx.marker().exists());
}

#[tokio::test]
async fn empty_data_dir_writes_no_marker_and_starts_no_schedule() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.data_dir = PathBuf::new();
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, report } = outcome else {
    panic!("expected start");
  };
  assert!(!report.schedule_started);
  assert!(!lifecycle.mark_listener_ready());
  assert!(!markers::previous_run_was_unclean(Path::new("")));
}

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_stops_the_schedule_checkpoints_removes_the_marker_and_closes() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;

  let mut options = fx.options(free_port());
  // Long enough that a kickoff could not have run before shutdown is
  // requested; the assertion is on the stopped schedule, not on timing.
  options.schedule_check_interval = Some(Duration::from_secs(60));
  options.schedule_kickoff = Some(Duration::from_secs(60));
  let stopped_accepting = Arc::new(AtomicBool::new(false));
  let flag = stopped_accepting.clone();
  options.stop_accepting = Some(Arc::new(move || {
    let flag = flag.clone();
    Box::pin(async move {
      flag.store(true, Ordering::SeqCst);
      Ok(())
    })
  }));

  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());
  assert!(lifecycle.schedule_is_running());

  let started = Instant::now();
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(
    started.elapsed() < TEST_TIMEOUT,
    "shutdown must be bounded: {:?}",
    started.elapsed()
  );
  assert!(
    matches!(result, ShutdownOutcome::Ok { full_save_ok: Some(true) }),
    "{result:?}"
  );
  assert!(stopped_accepting.load(Ordering::SeqCst));
  assert!(!fx.marker().exists(), "clean exit removes the marker");
  assert!(fx.worker.is_shutdown());
  assert!(!lifecycle.schedule_is_running(), "the schedule is stopped first");

  // Clean close: the WAL is checkpointed, and the database opens with its data.
  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  let wal_len = std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0);
  assert_eq!(wal_len, 0, "no non-empty -wal survives a clean shutdown");
  let conn = rusqlite::Connection::open(&fx.database_path()).expect("copy opens cleanly");
  let title: String = conn
    .query_row("SELECT title FROM pages WHERE id = 'p1'", [], |row| row.get(0))
    .expect("row");
  assert_eq!(title, "Durable");
  drop(conn);

  // The strict order: request → stop → save → close DB → marker → complete →
  // logger. The marker removal itself is asserted above.
  let order = [
    "|shutdown_requested|",
    "|shutdown|",
    "|shutdown_server_stopped|",
    "|shutdown_full_save_ok|",
    "|shutdown_database_closed|",
    "|shutdown_complete|",
    "|logger_closed|",
  ];
  let positions: Vec<usize> = order
    .iter()
    .map(|event| {
      fx
        .logger
        .position(event)
        .unwrap_or_else(|| panic!("{event} missing: {:?}", fx.logger.lines()))
    })
    .collect();
  assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{positions:?}");
}

#[tokio::test]
async fn a_failing_listener_stop_is_the_server_stage_and_skips_the_save() {
  let fx = make_fixture();
  let mut options = fx.options(free_port());
  options.stop_accepting = Some(Arc::new(|| Box::pin(async { Err("drain failed".to_string()) })));
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  match result {
    ShutdownOutcome::Failed {
      stage,
      error,
      full_save_ok,
    } => {
      assert_eq!(stage, ShutdownStage::Server);
      assert_eq!(error, "drain failed");
      assert_eq!(full_save_ok, None, "the full save is skipped");
    }
    other => panic!("expected a server-stage failure: {other:?}"),
  }
  // Bun returns before touching the database; the handle is still open.
  assert!(!fx.worker.is_shutdown());
}

#[tokio::test]
async fn repeated_shutdown_returns_the_same_outcome_and_does_no_work_twice() {
  let fx = make_fixture();
  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  let deadline = Lifecycle::default_shutdown_deadline();
  let first = lifecycle.request_shutdown(deadline).await;
  let second = lifecycle.request_shutdown(deadline).await;
  let third = lifecycle.request_shutdown(deadline).await;
  assert_eq!(first, second);
  assert_eq!(second, third);
  // No marker can be created once shutdown began.
  assert!(!lifecycle.mark_listener_ready());
  assert_eq!(fx.logger.count("|shutdown_requested|"), 1);
  assert_eq!(fx.logger.count("|shutdown_complete|"), 1);
  assert_eq!(fx.logger.count("|logger_closed|"), 1);
}

#[tokio::test]
async fn a_shutdown_that_cannot_close_in_time_is_reported_and_keeps_the_marker() {
  let fx = make_fixture();
  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());

  // One long job holds the worker past the deadline.
  let worker = fx.worker.clone();
  let slow = tokio::spawn(async move {
    worker
      .submit(|_conn| {
        std::thread::sleep(Duration::from_millis(400));
        Ok(())
      })
      .await
  });
  tokio::time::sleep(Duration::from_millis(20)).await;

  let result = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  match result {
    ShutdownOutcome::Failed {
      stage,
      full_save_ok,
      ..
    } => {
      assert_eq!(stage, ShutdownStage::Database);
      assert_eq!(full_save_ok, Some(false));
    }
    other => panic!("expected a database-stage failure: {other:?}"),
  }
  // A failed close is not a clean exit: the marker must survive so the next
  // run still reports the unclean shutdown.
  assert!(fx.marker().exists());
  let _ = slow.await;
  // Let the detached worker finish draining before the fixture is dropped.
  tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn a_restore_in_progress_defers_shutdown_until_it_finishes() {
  use rtwiki_lib::features::backup::RestoreGate;

  let fx = make_fixture();
  let gate = RestoreGate::new();
  let mut options = fx.options(free_port());
  options.restore_gate = Some(gate.clone());
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());

  let held = gate.acquire().await;
  let deferred = lifecycle.request_shutdown(Duration::from_millis(50)).await;
  assert_eq!(
    deferred,
    ShutdownOutcome::Deferred {
      restore_in_progress: true
    },
    "a restore holding the gate defers the shutdown"
  );
  // Nothing was stopped or closed under the restore, and the marker stays.
  assert!(!fx.worker.is_shutdown());
  assert!(fx.marker().exists());
  drop(held);

  let outcome = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownOutcome::Ok { .. }), "{outcome:?}");
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_busy_full_save_is_reported_but_keeps_the_marker() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Durable").await;
  let outcome = Lifecycle::start(fx.options(free_port())).await.expect("start");
  let StartupOutcome::Started { lifecycle, .. } = outcome else {
    panic!("expected start");
  };
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());

  // A second connection holding a read transaction keeps the WAL from being
  // truncated: `wal_checkpoint(TRUNCATE)` reports busy instead of waiting.
  let reader = rusqlite::Connection::open(fx.database_path()).expect("reader");
  reader
    .execute_batch("BEGIN; SELECT count(*) FROM pages;")
    .expect("read transaction");

  let result = lifecycle
    .request_shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  match &result {
    ShutdownOutcome::Ok { full_save_ok } => {
      assert_eq!(*full_save_ok, Some(false), "a busy checkpoint is reported: {result:?}");
    }
    other => panic!("expected a completed shutdown with a busy save: {other:?}"),
  }
  // Not a clean exit: the marker survives so the next start reports it.
  assert!(fx.marker().exists(), "a busy full save must not count as clean");
  assert!(fx.worker.is_shutdown());
  reader.execute_batch("COMMIT").expect("release the reader");
}

// ---------------------------------------------------------------------------
// Crash recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crash_recovery_replays_the_leftover_wal_and_sweeps_a_partial_backup() {
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Committed before the crash").await;
  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  assert!(
    std::fs::metadata(&wal).expect("wal exists").len() > 0,
    "the fixture must really have a non-empty -wal"
  );

  // A crash snapshot: copy the main file and its WAL while the connection is
  // still open (a power cut leaves exactly this pair), into a fresh folder.
  let crashed = fx.base.join("crashed");
  std::fs::create_dir_all(crashed.join("data")).expect("crash dir");
  let crashed_db = crashed.join("data").join("rtwiki.sqlite");
  std::fs::copy(&fx.database_path(), &crashed_db).expect("copy db");
  std::fs::copy(&wal, PathBuf::from(format!("{}-wal", crashed_db.display()))).expect("copy wal");
  // A crashed backup and a crashed run's marker.
  std::fs::create_dir_all(crashed.join("data").join("backups")).expect("backups");
  std::fs::write(
    partial_path_for(&crashed.join("data"), BackupSlot::Weekly),
    "incomplete",
  )
  .expect("partial");
  markers::create_clean_exit_marker(&crashed.join("data"));

  // Next start: the worker opens the database and SQLite replays the WAL.
  let logger = RecordingLogger::default();
  let worker = Arc::new(
    DbWorker::start_blocking(
      crashed_db.clone(),
      crashed.join("data").join("attachments"),
      shared_logger(&logger),
    )
    .expect("recovered worker starts"),
  );
  assert_eq!(page_count(&worker).await, 1, "committed WAL frames are recovered");

  // The lifecycle reports the unclean run and sweeps the partial backup.
  let options = LifecycleOptions::new(
    crashed.join("data"),
    worker.clone(),
    shared_logger(&logger),
    "127.0.0.1",
    free_port(),
  );
  let outcome = Lifecycle::start(options).await.expect("start");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(report.previous_run_unclean);
  assert_eq!(report.partial_backups_removed, 1);
  assert!(!partial_path_for(&crashed.join("data"), BackupSlot::Weekly).exists());

  let _ = worker.close(Duration::from_secs(5)).await;
}

// ---------------------------------------------------------------------------
// Portable paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runtime_paths_come_from_the_executable_location_not_the_cwd() {
  let exe = Path::new("C:/Somewhere/RTWiki/RTWiki.exe");
  let paths = runtime_paths_for_exe_path(exe).expect("paths");
  let cwd = std::env::current_dir().expect("cwd");
  assert_eq!(paths.exe_dir, PathBuf::from("C:/Somewhere/RTWiki"));
  assert_eq!(paths.data_dir, PathBuf::from("C:/Somewhere/RTWiki/data"));
  assert_eq!(
    paths.database_path,
    PathBuf::from("C:/Somewhere/RTWiki/data/rtwiki.sqlite")
  );
  assert_ne!(paths.data_dir, cwd.join("data"));
  // The real process resolves the same way: from its executable, never cwd.
  let resolved = rtwiki_lib::core::config::resolve_runtime_paths().expect("resolve");
  assert!(resolved.data_dir.ends_with("data"));
  assert_ne!(resolved.data_dir, cwd.join("data"));
}
