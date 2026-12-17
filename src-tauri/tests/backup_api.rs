//! Phase 8 Round A backup tests: the Rust port of the Bun suites
//! `tests/backup-service.test.ts`, `tests/backup-validation.test.ts`,
//! `tests/backup-schedule.test.ts` and the backup routes, exercised
//! against a temp DB (the full migration chain through the real
//! `DbWorker`) and the real Axum router. No listener is bound.
//!
//! Covers the durability requirements in the migration plan §4.7:
//! `.partial` then rename with no leftover, the startup sweep, refusal
//! while the attachment migration is incomplete, read-only candidate
//! validation (integrity where a throw is failure, foreign keys as a
//! separate step, `_migrations` in both directions), and the
//! scheduler's no-overlap / one-catch-up / failed-stays-due rules.

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides, BACKUP_SLOTS};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::backup::{
  create_backup, due_slots, list_backups, partial_path_for, slot_path, start_backup_schedule,
  sweep_partial_backups, validate_backup_file, BackupFailure, BackupOutcome, BackupSchedule,
  BackupScheduleOptions, BackupSlot,
};
use rtwiki_lib::features::settings::repo::{BackupSettings, BackupSlotSettings};
use rtwiki_lib::features::settings::service as settings_service;
use rtwiki_lib::http::build_router;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";

/// The required-migration set is process-wide (populated by
/// `run_migrations`), so tests in this binary run one at a time: a
/// second fixture's migration run must not clear the set while another
/// test validates a candidate. Cargo runs each integration file as its
/// own process, so this serialises only this binary.
fn test_guard() -> std::sync::MutexGuard<'static, ()> {
  static GUARD: Mutex<()> = Mutex::new(());
  GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------------------
// Recording logger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LogLine {
  level: &'static str,
  event: Option<String>,
  #[allow(dead_code)]
  message: String,
}

#[derive(Clone, Default)]
struct RecordingLogger {
  lines: Arc<Mutex<Vec<LogLine>>>,
}

impl RecordingLogger {
  fn push(&self, level: &'static str, message: &str, context: LogContext<'_>) {
    let event = context
      .iter()
      .find(|(key, _)| *key == "event")
      .and_then(|(_, value)| value.as_str())
      .map(str::to_string);
    self.lines.lock().expect("log lock").push(LogLine {
      level,
      event,
      message: message.to_string(),
    });
  }

  fn count(&self, level: &str, event: &str) -> usize {
    self
      .lines
      .lock()
      .expect("log lock")
      .iter()
      .filter(|line| line.level == level && line.event.as_deref() == Some(event))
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
}

fn shared_logger(logger: &RecordingLogger) -> SharedLogger {
  Arc::new(logger.clone())
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct Fixture {
  _temp: common::TempDir,
  base: PathBuf,
  worker: Arc<DbWorker>,
  state: Arc<AppState>,
  router: axum::Router,
  logger: RecordingLogger,
}

/// `empty_data_dir` reproduces the default test instance (Bun's `dataDir`
/// `''`), where every backup route must answer 503 and write nothing.
fn make_fixture_with(empty_data_dir: bool) -> Fixture {
  let temp = common::TempDir::new();
  let base = temp.join("app");
  std::fs::create_dir_all(&base).expect("app base");
  let web_dir = temp.join("web");
  std::fs::create_dir_all(web_dir.join("themes")).expect("web dir");
  std::fs::write(
    web_dir.join("index.html"),
    "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
  )
  .expect("index");
  let db_path = base.join("data").join("rtwiki.sqlite");
  let attachments_dir = base.join("data").join("attachments");
  let logger = RecordingLogger::default();
  let worker = Arc::new(
    DbWorker::start_blocking(db_path, attachments_dir, shared_logger(&logger))
      .expect("db worker starts"),
  );
  let mut config = create_config(&base, CreateConfigOverrides::default());
  if empty_data_dir {
    config.data_dir = PathBuf::new();
  }
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    shared_logger(&logger),
  ));
  let router = build_router(state.clone());
  Fixture {
    _temp: temp,
    base,
    worker,
    state,
    router,
    logger,
  }
}

fn make_fixture() -> Fixture {
  make_fixture_with(false)
}

impl Fixture {
  fn data_dir(&self) -> PathBuf {
    self.base.join("data")
  }

  fn backups_dir(&self) -> PathBuf {
    self.data_dir().join("backups")
  }

  fn database_path(&self) -> PathBuf {
    self.data_dir().join("rtwiki.sqlite")
  }
}

fn slot_settings(enabled: bool, interval_hours: i64, last_run_at: Option<&str>) -> BackupSlotSettings {
  BackupSlotSettings {
    enabled,
    interval_hours,
    last_run_at: last_run_at.map(str::to_string),
  }
}

fn settings_with(
  daily: BackupSlotSettings,
  weekly: BackupSlotSettings,
  monthly: BackupSlotSettings,
) -> BackupSettings {
  BackupSettings {
    slots: vec![
      ("daily".to_string(), daily),
      ("weekly".to_string(), weekly),
      ("monthly".to_string(), monthly),
    ],
  }
}

async fn write_settings(worker: &DbWorker, settings: BackupSettings) {
  settings_service::write_backup_settings(worker, settings)
    .await
    .expect("write backup settings");
}

async fn read_settings(worker: &DbWorker) -> BackupSettings {
  settings_service::read_backup_settings(worker)
    .await
    .expect("read backup settings")
}

async fn only_daily_due(worker: &DbWorker) {
  write_settings(
    worker,
    settings_with(
      slot_settings(true, 24, None),
      slot_settings(false, 168, None),
      slot_settings(false, 720, None),
    ),
  )
  .await;
}

async fn set_marker(worker: &DbWorker, key: &str, value: &str) {
  let key = key.to_string();
  let value = value.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
      )?;
      Ok(())
    })
    .await
    .expect("write marker");
}

fn backup_of(fx: &Fixture, slot: BackupSlot) -> PathBuf {
  slot_path(&fx.data_dir(), slot)
}

async fn take_backup(fx: &Fixture, slot: BackupSlot) -> (PathBuf, u64) {
  match create_backup(&fx.worker, &fx.data_dir(), slot, shared_logger(&fx.logger).as_ref()).await {
    Ok(BackupOutcome::Ok { path, byte_size, .. }) => (path, byte_size),
    other => panic!("backup failed: {other:?}"),
  }
}

/// A mutable copy of a good backup, for corrupting one thing at a time.
fn corrupt_into(source: &Path, target: &Path, mutate: impl FnOnce(&Connection)) {
  std::fs::copy(source, target).expect("copy backup");
  let conn = Connection::open(target).expect("open copy");
  mutate(&conn);
  drop(conn);
}

fn migration_names(conn: &Connection) -> Vec<String> {
  let mut stmt = conn.prepare("SELECT name FROM _migrations").expect("prepare");
  let rows = stmt
    .query_map([], |row| row.get::<_, String>(0))
    .expect("query")
    .collect::<Result<Vec<_>, _>>()
    .expect("rows");
  rows
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

struct HttpResponse {
  status: StatusCode,
  #[allow(dead_code)]
  headers: HeaderMap,
  body: String,
}

impl HttpResponse {
  fn json(&self) -> Value {
    serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
  }
}

async fn send(
  router: &axum::Router,
  method: Method,
  uri: &str,
  content_type: Option<&str>,
  body: &str,
) -> HttpResponse {
  let mut builder = Request::builder().method(method).uri(uri).header("host", HOST);
  if let Some(content_type) = content_type {
    builder = builder.header(header::CONTENT_TYPE, content_type);
  }
  let request = builder
    .body(Body::from(body.to_string()))
    .expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  HttpResponse {
    status,
    headers,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

fn url(path: &str) -> String {
  format!("{ORIGIN}{path}")
}

async fn get(router: &axum::Router, path: &str) -> HttpResponse {
  send(router, Method::GET, &url(path), None, "").await
}

async fn post_json(router: &axum::Router, path: &str, body: &Value) -> HttpResponse {
  send(
    router,
    Method::POST,
    &url(path),
    Some("application/json"),
    &body.to_string(),
  )
  .await
}

async fn put_json(router: &axum::Router, path: &str, body: &Value) -> HttpResponse {
  send(
    router,
    Method::PUT,
    &url(path),
    Some("application/json"),
    &body.to_string(),
  )
  .await
}

// ---------------------------------------------------------------------------
// Backup creation (tests/backup-service.test.ts)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backup_slot_is_a_bare_sqlite_file_with_the_committed_rows() {
  let _guard = test_guard();
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"alpha\"").await;

  let (path, byte_size) = take_backup(&fx, BackupSlot::Daily).await;
  assert_eq!(path, backup_of(&fx, BackupSlot::Daily));
  assert!(path.exists());
  assert!(byte_size > 0);

  // A single bare SQLite file: the header, then a normal rusqlite open.
  let bytes = std::fs::read(&path).expect("read backup");
  assert_eq!(&bytes[..16], b"SQLite format 3\0");
  let backup = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let marker: String = backup
    .query_row(
      "SELECT value FROM settings WHERE key = 'test.marker'",
      [],
      |row| row.get(0),
    )
    .expect("marker present in the backup");
  assert_eq!(marker, "\"alpha\"");
  let integrity: Vec<String> = {
    let mut stmt = backup.prepare("PRAGMA integrity_check").expect("prepare");
    stmt
      .query_map([], |row| row.get(0))
      .expect("query")
      .collect::<Result<_, _>>()
      .expect("rows")
  };
  assert_eq!(integrity, ["ok"]);
  drop(backup);

  assert!(
    !partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists(),
    "no .partial is left behind on success"
  );
}

#[tokio::test]
async fn backup_captures_rows_still_living_in_the_wal() {
  let _guard = test_guard();
  let fx = make_fixture();
  set_marker(&fx.worker, "test.wal", "\"only-in-wal\"").await;
  let wal = PathBuf::from(format!("{}-wal", fx.database_path().display()));
  assert!(
    wal.exists() && std::fs::metadata(&wal).expect("wal metadata").len() > 0,
    "the fixture must really have a non-empty -wal before the backup"
  );

  // The whole reason a copy is not the mechanism: VACUUM INTO reads through
  // the connection, so it sees committed WAL frames a file copy would miss.
  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let backup = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let value: String = backup
    .query_row("SELECT value FROM settings WHERE key = 'test.wal'", [], |row| {
      row.get(0)
    })
    .expect("row from the WAL is in the backup");
  assert_eq!(value, "\"only-in-wal\"");
}

#[tokio::test]
async fn taking_a_slot_leaves_the_other_slots_untouched() {
  let _guard = test_guard();
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"one\"").await;
  take_backup(&fx, BackupSlot::Weekly).await;
  take_backup(&fx, BackupSlot::Monthly).await;

  let weekly_before = std::fs::read(backup_of(&fx, BackupSlot::Weekly)).expect("weekly bytes");
  let monthly_before = std::fs::read(backup_of(&fx, BackupSlot::Monthly)).expect("monthly bytes");

  set_marker(&fx.worker, "test.marker", "\"two\"").await;
  take_backup(&fx, BackupSlot::Daily).await;

  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Weekly)).expect("weekly"),
    weekly_before,
    "the daily must not disturb the weekly"
  );
  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Monthly)).expect("monthly"),
    monthly_before,
    "the daily must not disturb the monthly"
  );

  // Taking it again, with no write in between, replaces only the daily.
  let first_daily = std::fs::read(backup_of(&fx, BackupSlot::Daily)).expect("daily");
  take_backup(&fx, BackupSlot::Daily).await;
  assert_eq!(
    std::fs::read(backup_of(&fx, BackupSlot::Daily)).expect("daily again"),
    first_daily
  );
}

#[tokio::test]
async fn a_failed_write_preserves_the_previous_good_backup() {
  let _guard = test_guard();
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"good\"").await;
  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let good_bytes = std::fs::read(&path).expect("good bytes");

  // Leave a write transaction open on the worker connection. VACUUM refuses
  // to run inside one ("cannot VACUUM from within a transaction") -- the
  // documented hazard the Bun service comments about -- so this is a real
  // failure of the VACUUM itself, after the previous backup is in place.
  fx.worker
    .submit(|conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      Ok(())
    })
    .await
    .expect("open transaction");

  let outcome = create_backup(
    &fx.worker,
    &fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger).as_ref(),
  )
  .await
  .expect("worker still answers");
  match &outcome {
    BackupOutcome::Err { reason, .. } => assert_eq!(*reason, BackupFailure::WriteFailed),
    other => panic!("expected a write failure: {other:?}"),
  }
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());

  // The previous good backup is byte-for-byte intact and still opens.
  assert_eq!(std::fs::read(&path).expect("slot"), good_bytes);
  let survivor = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let marker: String = survivor
    .query_row("SELECT value FROM settings WHERE key = 'test.marker'", [], |row| {
      row.get(0)
    })
    .expect("marker");
  assert_eq!(marker, "\"good\"");
  drop(survivor);

  // Roll the injected transaction back so the worker shuts down cleanly.
  fx.worker
    .submit(|conn| {
      conn.execute_batch("ROLLBACK")?;
      Ok(())
    })
    .await
    .expect("rollback");
}

#[tokio::test]
async fn a_stale_partial_for_the_slot_is_replaced() {
  let _guard = test_guard();
  let fx = make_fixture();
  std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
  let partial = partial_path_for(&fx.data_dir(), BackupSlot::Daily);
  std::fs::write(&partial, "left over from a crash").expect("stale partial");
  assert!(partial.exists());

  take_backup(&fx, BackupSlot::Daily).await;
  assert!(!partial.exists());
}

#[tokio::test]
async fn concurrent_backups_of_the_same_slot_do_not_destroy_each_other() {
  let _guard = test_guard();
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"concurrent\"").await;
  let logger = shared_logger(&fx.logger);
  let data_dir = fx.data_dir();

  // Bun is safe here by accident of its event loop: VACUUM is synchronous, so
  // the remove-partial / vacuum / rename sequence never interleaves. The Rust
  // port awaits the worker in the middle, so the service serialises itself;
  // without that, the second run deletes the first's in-progress file and the
  // first rename fails.
  let first = create_backup(&fx.worker, &data_dir, BackupSlot::Daily, logger.as_ref());
  let second = create_backup(&fx.worker, &data_dir, BackupSlot::Daily, logger.as_ref());
  let (first, second) = tokio::join!(first, second);
  assert!(matches!(first, Ok(BackupOutcome::Ok { .. })), "{first:?}");
  assert!(matches!(second, Ok(BackupOutcome::Ok { .. })), "{second:?}");
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  let slot = Connection::open_with_flags(
    backup_of(&fx, BackupSlot::Daily),
    OpenFlags::SQLITE_OPEN_READ_ONLY,
  )
  .expect("slot opens");
  let integrity: String = slot
    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
    .expect("integrity");
  assert_eq!(integrity, "ok");
}

#[tokio::test]
async fn backup_refuses_while_the_attachment_migration_is_incomplete() {
  let _guard = test_guard();
  let fx = make_fixture();

  // Reproduce the window between 007 (nullable `data`) and 008 (skipped
  // while any row still has its bytes on disk): rebuild `attachments`
  // with the nullable shape and one row holding only a stored name.
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE attachments RENAME TO attachments_settled;
         CREATE TABLE attachments (
           id TEXT PRIMARY KEY,
           mime_type TEXT NOT NULL,
           byte_size INTEGER NOT NULL,
           original_name TEXT,
           checksum TEXT,
           created_at TEXT NOT NULL,
           stored_name TEXT NOT NULL,
           data BLOB
         );
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, stored_name, data)
         VALUES ('a1', 'image/png', 10, 'a.png', NULL, '2026-01-01T00:00:00.000Z', 'a1.png', NULL);
         DROP TABLE attachments_settled;
         PRAGMA foreign_keys = ON;",
      )?;
      Ok(())
    })
    .await
    .expect("mid-migration fixture");

  let outcome = create_backup(
    &fx.worker,
    &fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger).as_ref(),
  )
  .await
  .expect("worker answers");
  assert!(matches!(
    outcome,
    BackupOutcome::Err {
      reason: BackupFailure::MidMigrationAttachments,
      ..
    }
  ));
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  assert_eq!(fx.logger.count("warn", "backup_refused"), 1);
}

#[tokio::test]
async fn a_fully_migrated_database_is_not_mistaken_for_a_mid_migration_one() {
  let _guard = test_guard();
  let fx = make_fixture();
  // New rows carry bytes and bytes_stored = 1; a deliberate absence carries 0.
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data)
         VALUES ('a2', 'image/png', 4, 'a.png', NULL, '2026-01-01T00:00:00.000Z', x'01020304')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("attachment row");
  take_backup(&fx, BackupSlot::Daily).await;
}

#[tokio::test]
async fn sweep_removes_every_partial_and_leaves_real_backups_alone() {
  let _guard = test_guard();
  let fx = make_fixture();
  std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
  std::fs::write(partial_path_for(&fx.data_dir(), BackupSlot::Daily), "incomplete").expect("daily");
  std::fs::write(partial_path_for(&fx.data_dir(), BackupSlot::Weekly), "incomplete").expect("weekly");
  let keep = backup_of(&fx, BackupSlot::Monthly);
  std::fs::write(&keep, "a real backup").expect("real slot");

  let removed = sweep_partial_backups(&fx.data_dir(), shared_logger(&fx.logger).as_ref())
    .expect("sweep");
  assert_eq!(removed, 2);
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Daily).exists());
  assert!(!partial_path_for(&fx.data_dir(), BackupSlot::Weekly).exists());
  assert_eq!(std::fs::read_to_string(&keep).expect("kept"), "a real backup");
  assert_eq!(fx.logger.count("info", "backup_sweep"), 1);

  // No directory: nothing to do, no error.
  assert_eq!(
    sweep_partial_backups(Path::new(""), shared_logger(&fx.logger).as_ref()).expect("empty"),
    0
  );
}

#[tokio::test]
async fn listing_reports_every_slot_including_absent_ones() {
  let _guard = test_guard();
  let fx = make_fixture();
  take_backup(&fx, BackupSlot::Weekly).await;

  let listed = list_backups(&fx.data_dir());
  let names: Vec<&str> = listed.iter().map(|file| file.slot.as_str()).collect();
  assert_eq!(names, BACKUP_SLOTS);
  assert_eq!(
    listed.iter().find(|f| f.slot == BackupSlot::Daily).unwrap().byte_size,
    None
  );
  let weekly = listed.iter().find(|f| f.slot == BackupSlot::Weekly).unwrap();
  assert!(weekly.byte_size.unwrap() > 0);
  assert_eq!(weekly.filename, "rtwiki-backup-weekly");
  assert!(weekly.modified_at.is_some());
}

#[tokio::test]
async fn the_backup_is_the_database_only_and_never_contains_logs() {
  let _guard = test_guard();
  let fx = make_fixture();
  // Logs live beside `data/`, not inside it, but assert the invariant on the
  // bytes: a marker written to the log must not appear in any backup.
  let logs = fx.base.join("logs");
  std::fs::create_dir_all(&logs).expect("logs dir");
  std::fs::write(logs.join("rtwiki.log"), "LOG-MARKER-MUST-NOT-BE-BACKED-UP").expect("log");

  let (path, _) = take_backup(&fx, BackupSlot::Daily).await;
  let bytes = std::fs::read(&path).expect("backup bytes");
  assert!(
    !bytes
      .windows(b"LOG-MARKER-MUST-NOT-BE-BACKED-UP".len())
      .any(|window| window == b"LOG-MARKER-MUST-NOT-BE-BACKED-UP"),
    "logs are excluded from backups"
  );
  // One file per slot, no directory of extras.
  let entries: Vec<_> = std::fs::read_dir(fx.backups_dir())
    .expect("backups dir")
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .collect();
  assert_eq!(entries, ["rtwiki-backup-daily"]);
}

// ---------------------------------------------------------------------------
// Due slots (tests/backup-service.test.ts + tests/backup-schedule.test.ts)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn due_slots_treat_never_taken_as_due_and_disabled_as_not() {
  let _guard = test_guard();
  let fx = make_fixture();
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now()).await.expect("due"),
    vec![BackupSlot::Daily, BackupSlot::Weekly, BackupSlot::Monthly]
  );

  write_settings(
    &fx.worker,
    settings_with(
      slot_settings(false, 24, None),
      slot_settings(true, 168, None),
      slot_settings(true, 720, None),
    ),
  )
  .await;
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now()).await.expect("due"),
    vec![BackupSlot::Weekly, BackupSlot::Monthly]
  );
}

#[tokio::test]
async fn a_missed_run_is_caught_up_exactly_once() {
  let _guard = test_guard();
  let fx = make_fixture();
  // Three days closed: the daily is overdue by three days, but there is one
  // daily slot, so one backup -- not three identical files.
  let three_days_ago = (chrono::Utc::now() - chrono::Duration::days(3))
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  write_settings(
    &fx.worker,
    settings_with(
      slot_settings(true, 24, Some(&three_days_ago)),
      slot_settings(true, 168, Some(&three_days_ago)),
      slot_settings(true, 720, Some(&three_days_ago)),
    ),
  )
  .await;
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now()).await.expect("due"),
    vec![BackupSlot::Daily]
  );
}

// ---------------------------------------------------------------------------
// Scheduler (tests/backup-schedule.test.ts)
// ---------------------------------------------------------------------------

fn start_schedule(fx: &Fixture, check_interval: Duration, kickoff: Duration) -> BackupSchedule {
  let mut options = BackupScheduleOptions::new(
    fx.data_dir(),
    fx.worker.clone(),
    shared_logger(&fx.logger),
  );
  options.check_interval = Some(check_interval);
  options.kickoff = Some(kickoff);
  start_backup_schedule(options).expect("schedule starts")
}

#[tokio::test]
async fn the_overlap_guard_runs_one_backup_for_many_triggers() {
  let _guard = test_guard();
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  // Twelve triggers in one tick: the first holds the gate; the rest join it.
  tokio::join!(
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due(),
    schedule.run_due()
  );

  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert!(backup_of(&fx, BackupSlot::Daily).exists());
}

#[tokio::test]
async fn the_overlap_guard_is_released_after_success_and_can_run_again() {
  let _guard = test_guard();
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert_eq!(
    due_slots(&fx.worker, chrono::Utc::now()).await.expect("due"),
    Vec::<BackupSlot>::new(),
    "a successful run stamps the slot"
  );

  // The next day's check: make it due again; the guard must not still be held.
  only_daily_due(&fx.worker).await;
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 2);
}

#[tokio::test]
async fn a_failed_backup_stays_due_and_does_not_wedge_the_schedule() {
  let _guard = test_guard();
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(&fx, Duration::from_secs(3_600), Duration::from_secs(3_600));

  // A failure with no exception: `backups/` replaced by a file, so the
  // service reports `unavailable` and returns rather than throwing.
  let _ = std::fs::remove_dir_all(fx.backups_dir());
  std::fs::write(fx.backups_dir(), "not a directory").expect("backups as file");
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 0);
  assert_eq!(fx.logger.count("warn", "backup_scheduled_failed"), 1);
  assert_eq!(
    read_settings(&fx.worker).await.slots[0].1.last_run_at,
    None,
    "a failed backup is never stamped, so it stays due for retry"
  );

  // Put it back: still due, guard released, next run succeeds.
  std::fs::remove_file(fx.backups_dir()).expect("remove file");
  std::fs::create_dir_all(fx.backups_dir()).expect("recreate dir");
  schedule.run_due().await;
  assert_eq!(fx.logger.count("info", "backup_written"), 1);
  assert!(read_settings(&fx.worker).await.slots[0].1.last_run_at.is_some());
}

#[tokio::test]
async fn the_kickoff_timer_runs_due_slots_and_stamps_them() {
  let _guard = test_guard();
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(
    &fx,
    Duration::from_millis(50),
    Duration::from_millis(10),
  );

  timeout(TIMEOUT, async {
    loop {
      if backup_of(&fx, BackupSlot::Daily).exists() {
        break;
      }
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The stamp follows the file write; wait for the whole run to settle.
    loop {
      if read_settings(&fx.worker).await.slots[0].1.last_run_at.is_some() {
        break;
      }
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
  })
  .await
  .expect("scheduled backup ran");
  schedule.stop();

  // Later checks have nothing due, so no second backup.
  let written = fx.logger.count("info", "backup_written");
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert_eq!(fx.logger.count("info", "backup_written"), written);
}

#[tokio::test]
async fn stop_cancels_the_timers() {
  let _guard = test_guard();
  let fx = make_fixture();
  only_daily_due(&fx.worker).await;
  let schedule = start_schedule(
    &fx,
    Duration::from_millis(20),
    Duration::from_millis(40),
  );
  schedule.stop();
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert!(!backup_of(&fx, BackupSlot::Daily).exists());
  assert_eq!(fx.logger.count("info", "backup_written"), 0);
}

#[tokio::test]
async fn no_schedule_without_a_data_directory() {
  let _guard = test_guard();
  let fx = make_fixture();
  let mut options = BackupScheduleOptions::new(
    PathBuf::new(),
    fx.worker.clone(),
    shared_logger(&fx.logger),
  );
  options.check_interval = Some(Duration::from_secs(1));
  options.kickoff = Some(Duration::from_secs(1));
  assert!(start_backup_schedule(options).is_none());
}

// ---------------------------------------------------------------------------
// Validation (tests/backup-validation.test.ts)
// ---------------------------------------------------------------------------

struct ValidationFixture {
  fx: Fixture,
  good_backup: PathBuf,
}

async fn validation_fixture() -> ValidationFixture {
  let fx = make_fixture();
  set_marker(&fx.worker, "test.marker", "\"valid\"").await;
  let (good_backup, _) = take_backup(&fx, BackupSlot::Daily).await;
  ValidationFixture { fx, good_backup }
}

#[tokio::test]
async fn a_valid_backup_is_accepted_with_the_size_and_date_the_dialog_needs() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let outcome = validate_backup_file(&fixture.good_backup, shared_logger(&fixture.fx.logger).as_ref());
  match outcome {
    rtwiki_lib::features::backup::ValidationOutcome::Ok(candidate) => {
      assert!(candidate.byte_size > 0);
      assert!(chrono::DateTime::parse_from_rfc3339(&candidate.modified_at).is_ok());
      assert_eq!(candidate.path, fixture.good_backup);
    }
    other => panic!("expected a valid backup: {other:?}"),
  }
}

#[tokio::test]
async fn a_freshly_migrated_backup_records_every_required_migration() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let conn = Connection::open_with_flags(&fixture.good_backup, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .expect("open backup");
  let names = migration_names(&conn);
  drop(conn);
  assert!(names.contains(&"013_create_import_sources".to_string()));
  assert!(names.contains(&"017_template_snippet_flags".to_string()));
  assert!(validate_backup_file(&fixture.good_backup, shared_logger(&fixture.fx.logger).as_ref()).is_ok());
}

#[tokio::test]
async fn not_a_file_and_not_a_database_are_refused() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);

  let missing = fixture.fx.backups_dir().join("nope.sqlite");
  assert_eq!(
    validate_backup_file(&missing, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotAFile
    )
  );

  let directory = fixture.fx.backups_dir().join("a-directory");
  std::fs::create_dir_all(&directory).expect("directory");
  assert_eq!(
    validate_backup_file(&directory, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotAFile
    )
  );

  let photo = fixture.fx.backups_dir().join("holiday.png");
  std::fs::write(
    &photo,
    [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0, 0, 0, 0, 0],
  )
  .expect("photo");
  assert_eq!(
    validate_backup_file(&photo, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::NotADatabase
    )
  );
}

#[tokio::test]
async fn corrupt_files_are_refused_where_integrity_check_throws_or_disagrees() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);
  let full = std::fs::read(&fixture.good_backup).expect("good bytes");
  for (label, fraction) in [("gentle", 0.6), ("aggressive", 0.3)] {
    let path = fixture.fx.backups_dir().join(format!("{label}.sqlite"));
    std::fs::write(&path, &full[..(full.len() as f64 * fraction) as usize]).expect("truncated");
    assert_eq!(
      validate_backup_file(&path, logger.as_ref()),
      rtwiki_lib::features::backup::ValidationOutcome::Err(
        rtwiki_lib::features::backup::BackupValidationReason::Corrupt
      ),
      "{label} truncation"
    );
  }
}

#[tokio::test]
async fn an_orphaned_foreign_key_is_refused_even_when_integrity_is_ok() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let path = fixture.fx.backups_dir().join("orphan.sqlite");
  corrupt_into(&fixture.good_backup, &path, |target| {
    // `search_index.page_id` references `pages(id)`. Enforcement is turned
    // off so the orphan can exist at all (the bundled SQLite defaults it on).
    target
      .execute_batch("PRAGMA foreign_keys = OFF")
      .expect("disable fk");
    target
      .execute(
        "INSERT INTO search_index (page_id, title, content) VALUES ('no-such-page', 'Ghost', 'x')",
        [],
      )
      .expect("orphan insert");
  });

  // The orphan is real, and integrity_check alone does not see it.
  let target = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let integrity: String = target
    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
    .expect("integrity");
  assert_eq!(integrity, "ok");
  let violations = {
    let mut stmt = target.prepare("PRAGMA foreign_key_check").expect("prepare");
    let mut rows = stmt.query([]).expect("query");
    let mut count = 0;
    while rows.next().expect("row").is_some() {
      count += 1;
    }
    count
  };
  assert_eq!(violations, 1);
  drop(target);

  assert_eq!(
    validate_backup_file(&path, shared_logger(&fixture.fx.logger).as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::ForeignKeyViolation
    )
  );
}

#[tokio::test]
async fn the_schema_must_match_the_build_in_both_directions() {
  let _guard = test_guard();
  let fixture = validation_fixture().await;
  let logger = shared_logger(&fixture.fx.logger);

  let newer = fixture.fx.backups_dir().join("newer.sqlite");
  corrupt_into(&fixture.good_backup, &newer, |target| {
    target
      .execute("INSERT INTO _migrations (name) VALUES ('999_from_the_future')", [])
      .expect("insert future migration");
  });
  assert_eq!(
    validate_backup_file(&newer, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaTooNew
    )
  );

  let behind = fixture.fx.backups_dir().join("behind.sqlite");
  corrupt_into(&fixture.good_backup, &behind, |target| {
    target
      .execute("DELETE FROM _migrations WHERE name = '003_page_hierarchy'", [])
      .expect("delete migration");
  });
  assert_eq!(
    validate_backup_file(&behind, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaMissingMigration
    )
  );

  // A sound SQLite database that is not an RTWiki one: only the migration
  // check can tell, and it refuses.
  let other = fixture.fx.backups_dir().join("other.sqlite");
  let conn = Connection::open(&other).expect("create other db");
  conn
    .execute("CREATE TABLE something_else (id INTEGER PRIMARY KEY)", [])
    .expect("other table");
  drop(conn);
  assert_eq!(
    validate_backup_file(&other, logger.as_ref()),
    rtwiki_lib::features::backup::ValidationOutcome::Err(
      rtwiki_lib::features::backup::BackupValidationReason::SchemaMissingMigration
    )
  );
}

// ---------------------------------------------------------------------------
// Backup routes (GET / inspect / settings / run)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_overview_returns_slots_settings_due_and_filenames() {
  let _guard = test_guard();
  let fx = make_fixture();
  let response = get(&fx.router, "/api/backup").await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["backups"].as_array().expect("backups").len(), 3);
  assert_eq!(body["backups"][0]["slot"], json!("daily"));
  assert_eq!(body["backups"][0]["byteSize"], Value::Null);
  assert_eq!(body["settings"]["slots"]["daily"]["intervalHours"], json!(24));
  assert_eq!(body["due"], json!(["daily", "weekly", "monthly"]));
  assert_eq!(body["filenames"]["daily"], json!("rtwiki-backup-daily"));
  assert_eq!(body["filenames"]["weekly"], json!("rtwiki-backup-weekly"));
  assert_eq!(body["filenames"]["monthly"], json!("rtwiki-backup-monthly"));
}

#[tokio::test]
async fn every_backup_route_reports_unavailable_without_a_data_directory() {
  let _guard = test_guard();
  let fx = make_fixture_with(true);
  for response in [
    get(&fx.router, "/api/backup").await,
    get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-daily").await,
    put_json(&fx.router, "/api/backup/settings", &json!({"slots": {}})).await,
    post_json(&fx.router, "/api/backup/run", &json!({"slot": "daily"})).await,
  ] {
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.json(), json!({"error": "Backup is unavailable"}));
  }
}

#[tokio::test]
async fn settings_round_trip_and_scheduler_enable_disable() {
  let _guard = test_guard();
  let fx = make_fixture();

  // Enable only the monthly at a custom interval.
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {
      "daily": {"enabled": false},
      "monthly": {"intervalHours": 48}
    }}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["slots"]["daily"]["enabled"], json!(false));
  assert_eq!(body["slots"]["daily"]["intervalHours"], json!(24));
  assert_eq!(body["slots"]["monthly"]["enabled"], json!(true));
  assert_eq!(body["slots"]["monthly"]["intervalHours"], json!(48));

  // Persisted, and the scheduler's due list respects it: weekly and monthly
  // have never run, daily is disabled.
  let overview = get(&fx.router, "/api/backup").await.json();
  assert_eq!(overview["settings"]["slots"]["monthly"]["intervalHours"], json!(48));
  assert_eq!(overview["due"], json!(["weekly", "monthly"]));

  // Unknown slots and non-record entries are ignored, as Bun's loop skips them.
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"hourly": {"enabled": false}, "weekly": 7}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(response.json()["slots"]["weekly"]["enabled"], json!(true));
}

#[tokio::test]
async fn a_settings_put_merges_every_slot_in_one_write() {
  let _guard = test_guard();
  let fx = make_fixture();
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {
      "daily": {"enabled": false, "intervalHours": 5},
      "weekly": {"enabled": false},
      "monthly": {"intervalHours": 720}
    }}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  for slot in ["daily", "weekly", "monthly"] {
    assert_eq!(
      body["slots"][slot]["enabled"],
      json!(slot == "monthly"),
      "{slot}"
    );
  }
  assert_eq!(body["slots"]["daily"]["intervalHours"], json!(5));
  assert_eq!(body["slots"]["weekly"]["intervalHours"], json!(168));
  assert_eq!(body["slots"]["monthly"]["intervalHours"], json!(720));

  // The persisted row is exactly the response: the merge ran in one closure,
  // so no update can be lost between a read and a write.
  let settings = read_settings(&fx.worker).await;
  assert_eq!(settings.slots[0].1.interval_hours, 5);
  assert!(!settings.slots[1].1.enabled);
}

#[tokio::test]
async fn settings_refusals_match_bun() {
  let _guard = test_guard();
  let fx = make_fixture();

  for body in [json!({}), json!({"slots": []}), json!({"slots": 3})] {
    let response = put_json(&fx.router, "/api/backup/settings", &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(response.json(), json!({"error": "Invalid settings"}));
  }

  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"daily": {"intervalHours": 0}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Invalid interval for daily"}));

  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"weekly": {"intervalHours": null}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Invalid interval for weekly"}));

  // Nothing was persisted by any refusal.
  let settings = read_settings(&fx.worker).await;
  assert_eq!(settings.slots[0].1.interval_hours, 24);
  assert_eq!(settings.slots[1].1.interval_hours, 168);
}

#[tokio::test]
async fn run_takes_a_backup_and_follows_bun_by_not_stamping_last_run() {
  let _guard = test_guard();
  let fx = make_fixture();
  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "daily"})).await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  assert_eq!(body["slot"], json!("daily"));
  assert!(body["byteSize"].as_u64().expect("byteSize") > 0);
  assert!(backup_of(&fx, BackupSlot::Daily).exists());

  // Bun's run route calls createBackup only: the slot stays due and is NOT
  // stamped. (The task brief expected a stamp; the Bun source is authoritative.)
  assert_eq!(
    read_settings(&fx.worker).await.slots[0].1.last_run_at,
    None
  );
  assert!(get(&fx.router, "/api/backup").await.json()["due"]
    .as_array()
    .expect("due")
    .contains(&json!("daily")));

  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "hourly"})).await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Unknown backup period"}));

  let response = post_json(&fx.router, "/api/backup/run", &json!({})).await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Unknown backup period"}));

  // A classified service failure is a 409 with the reason code, not a 500.
  std::fs::remove_dir_all(fx.backups_dir()).expect("remove backups dir");
  std::fs::write(fx.backups_dir(), "not a directory").expect("backups as file");
  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "weekly"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(response.json(), json!({"ok": false, "reason": "unavailable"}));
  assert_eq!(fx.logger.count("warn", "backup_manual_failed"), 1);
}

#[tokio::test]
async fn inspect_route_reports_verdicts_and_path_refusals() {
  let _guard = test_guard();
  let fx = make_fixture();
  take_backup(&fx, BackupSlot::Daily).await;

  let response = get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-daily").await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  assert!(body["candidate"]["byteSize"].as_u64().expect("size") > 0);
  assert!(body["candidate"]["path"]
    .as_str()
    .expect("path")
    .ends_with("backups/rtwiki-backup-daily"));

  let response = get(&fx.router, "/api/backup/inspect").await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "A backup file is required"}));

  let response = get(&fx.router, "/api/backup/inspect?file=..%2Frtwiki.sqlite").await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(
    response.json(),
    json!({"kind": "path-outside-backups", "filename": "../rtwiki.sqlite"})
  );

  let response = get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-monthly").await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(response.json(), json!({"ok": false, "reason": "not-a-file"}));
}

#[tokio::test]
async fn wrong_methods_fall_through_to_buns_not_found() {
  let _guard = test_guard();
  let fx = make_fixture();
  for (method, path) in [
    (Method::DELETE, "/api/backup/run"),
    (Method::POST, "/api/backup/inspect"),
    (Method::GET, "/api/backup/settings"),
    (Method::PUT, "/api/backup"),
  ] {
    let response = send(&fx.router, method.clone(), &url(path), None, "").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND, "{method} {path}");
    assert_eq!(response.json(), json!({"error": "Not found"}), "{method} {path}");
  }
}

#[tokio::test]
async fn restore_request_preflight_matches_bun() {
  let _guard = test_guard();
  let fx = make_fixture();

  // The route itself (202 swap, 409 refusals, rollback) is covered by
  // `backup_restore.rs`; this pins the preflight in Bun's order: token
  // first, then the JSON body, then a filename.
  let request = |token: Option<&str>, body: &str, content_type: Option<&str>| {
    let mut builder = Request::builder()
      .method(Method::POST)
      .uri(url("/api/backup/restore"))
      .header("host", HOST);
    if let Some(token) = token {
      builder = builder.header("x-rtwiki-shutdown-token", token);
    }
    if let Some(content_type) = content_type {
      builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder.body(Body::from(body.to_string())).expect("request")
  };

  let token = fx.state.shutdown_token.clone();
  let response = rtwiki_lib::features::backup::restore_preflight(request(None, "{}", Some("application/json")), &token)
    .await
    .expect_err("no token");
  assert_eq!(response.status(), StatusCode::FORBIDDEN);

  let response = rtwiki_lib::features::backup::restore_preflight(
    request(Some("wrong"), "{}", Some("application/json")),
    &token,
  )
  .await
  .expect_err("wrong token");
  assert_eq!(response.status(), StatusCode::FORBIDDEN);

  let response = rtwiki_lib::features::backup::restore_preflight(
    request(Some(&token), "{\"file\":\"\"}", Some("application/json")),
    &token,
  )
  .await
  .expect_err("empty filename");
  assert_eq!(response.status(), StatusCode::BAD_REQUEST);

  let filename = rtwiki_lib::features::backup::restore_preflight(
    request(
      Some(&token),
      "{\"file\":\"rtwiki-backup-daily\"}",
      Some("application/json"),
    ),
    &token,
  )
  .await
  .expect("valid preflight");
  assert_eq!(filename, "rtwiki-backup-daily");
}