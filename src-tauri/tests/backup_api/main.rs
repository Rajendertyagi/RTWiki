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

#[path = "../common/mod.rs"]
mod common;

mod routes;
mod schedule;
mod slots;
mod sweep;
mod validation;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides, BACKUP_SLOTS};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::backup::{
  create_backup, due_slots, due_slots_from_settings, list_backups, partial_path_for, slot_path,
  start_backup_schedule, sweep_partial_backups, validate_backup_file, BackupFailure, BackupOutcome,
  BackupSchedule, BackupScheduleOptions, BackupSlot,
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
async fn test_guard() -> tokio::sync::MutexGuard<'static, ()> {
  static GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  GUARD.lock().await
}

// ---------------------------------------------------------------------------
// Recording logger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LogLine {
  level: &'static str,
  event: Option<String>,
  detail: Option<String>,
  #[allow(dead_code)]
  message: String,
}

#[derive(Clone, Default)]
struct RecordingLogger {
  lines: Arc<Mutex<Vec<LogLine>>>,
}

impl RecordingLogger {
  fn push(&self, level: &'static str, message: &str, context: LogContext<'_>) {
    let field = |name: &str| {
      context
        .iter()
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value.as_str())
        .map(str::to_string)
    };
    self.lines.lock().expect("log lock").push(LogLine {
      level,
      event: field("event"),
      detail: field("detail"),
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

  /// The logged `detail` values for one level and event, in log order.
  fn details(&self, level: &str, event: &str) -> Vec<String> {
    self
      .lines
      .lock()
      .expect("log lock")
      .iter()
      .filter(|line| line.level == level && line.event.as_deref() == Some(event))
      .filter_map(|line| line.detail.clone())
      .collect()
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
  let router = build_router(state.clone()).expect("build router");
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

fn slot_settings(
  enabled: bool,
  interval_hours: i64,
  last_run_at: Option<&str>,
) -> BackupSlotSettings {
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
  match create_backup(
    &fx.worker,
    &fx.data_dir(),
    slot,
    shared_logger(&fx.logger).as_ref(),
  )
  .await
  {
    Ok(BackupOutcome::Ok {
      path, byte_size, ..
    }) => (path, byte_size),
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
  let mut stmt = conn
    .prepare("SELECT name FROM _migrations")
    .expect("prepare");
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
  let mut builder = Request::builder()
    .method(method)
    .uri(uri)
    .header("host", HOST);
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
