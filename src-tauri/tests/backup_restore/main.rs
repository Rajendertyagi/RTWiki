//! Phase 8 Round B restore tests: the Rust port of the Bun suites
//! `tests/backup-restore-roundtrip.test.ts`, `tests/backup-restore-rollback.test.ts`
//! and `tests/backup-restore-settings.test.ts`, plus the `POST
//! /api/backup/restore` route contract. Exercised against a temp DB (the full
//! migration chain through the real `DbWorker`) and the real Axum router; no
//! listener is bound.
//!
//! Covers the migration plan §4.7 durability requirements: close before
//! restore, database and `-wal`/`-shm` moved aside, backup copied not
//! consumed, previous database kept and rolled back on failure.

#[path = "../common/mod.rs"]
mod common;

mod cancel;
mod reopen;
mod rollback;
mod route;
mod staging;
mod swap;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::backup::{
  assess_restore_leftovers, backup_gate, begin_restore_operation, create_backup,
  finish_restore_operation, interrupted_restore_message, perform_restore, perform_restore_with,
  pre_restore_path, read_restore_journal, remove_restore_journal, restore_gate, spawn_restore,
  spawn_restore_for_operation, spawn_restore_with, write_restore_journal, BackupOutcome,
  BackupSlot, BackupValidationReason, JournalWorkerState, RealRestoreFileOps, RestoreAdmission,
  RestoreFailure, RestoreFileOps, RestoreJournal, RestoreJournalRead, RestoreLeftover,
  RestoreOutcome, RestoreSettlement, RestoreStage, ValidationOutcome,
  RESTORE_JOURNAL_SCHEMA_VERSION, RESTORE_STAGING_FILENAME,
};
use rtwiki_lib::http::build_router;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";
const DEADLINE: Duration = Duration::from_secs(5);

/// The required-migration set is process-wide; keep this binary's tests
/// sequential like `backup_api.rs` does.
async fn test_guard() -> tokio::sync::MutexGuard<'static, ()> {
  static GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  GUARD.lock().await
}

// ---------------------------------------------------------------------------
// Logger
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct LogLine {
  level: &'static str,
  event: Option<String>,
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
  base: PathBuf,
  worker: Arc<DbWorker>,
  state: Arc<AppState>,
  router: axum::Router,
  logger: RecordingLogger,
  // Last field: removed last, after the DB handles are dropped.
  _temp: common::TempDir,
}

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
  let logger = RecordingLogger::default();
  let worker = Arc::new(
    DbWorker::start_blocking(
      base.join("data").join("rtwiki.sqlite"),
      base.join("data").join("attachments"),
      shared_logger(&logger),
    )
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
    base,
    worker,
    state,
    router,
    logger,
    _temp: temp,
  }
}

fn make_fixture() -> Fixture {
  make_fixture_with(false)
}

impl Fixture {
  fn data_dir(&self) -> PathBuf {
    self.base.join("data")
  }

  fn database_path(&self) -> PathBuf {
    self.data_dir().join("rtwiki.sqlite")
  }
}

async fn exec(worker: &DbWorker, sql: &'static str) {
  worker
    .submit(move |conn| {
      conn.execute_batch(sql)?;
      Ok(())
    })
    .await
    .expect("seed sql");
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

async fn take_backup(fx: &Fixture) -> PathBuf {
  match create_backup(
    &fx.worker,
    &fx.data_dir(),
    BackupSlot::Daily,
    shared_logger(&fx.logger).as_ref(),
  )
  .await
  {
    Ok(BackupOutcome::Ok { path, .. }) => path,
    other => panic!("backup failed: {other:?}"),
  }
}

/// Reads one page title through a fresh read-only connection, so it works
/// whether or not the worker is open.
fn page_titles(path: &Path) -> Vec<String> {
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  let mut stmt = conn
    .prepare("SELECT title FROM pages WHERE deleted_at IS NULL ORDER BY title")
    .expect("prepare");
  let rows = stmt
    .query_map([], |row| row.get::<_, String>(0))
    .expect("query")
    .collect::<Result<Vec<_>, _>>()
    .expect("rows");
  rows
}

fn setting_value(path: &Path, key: &str) -> Option<String> {
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("open");
  conn
    .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
      row.get::<_, String>(0)
    })
    .ok()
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
  token: Option<&str>,
  body: &str,
) -> HttpResponse {
  let mut builder = Request::builder()
    .method(method)
    .uri(uri)
    .header("host", HOST);
  if let Some(content_type) = content_type {
    builder = builder.header(header::CONTENT_TYPE, content_type);
  }
  if let Some(token) = token {
    builder = builder.header("x-rtwiki-shutdown-token", token);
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

/// Waits (bounded) until the operation reports `expected` as its state.
async fn wait_for_restore_state(operation_id: &str, expected: &str) {
  let deadline = std::time::Instant::now() + TIMEOUT;
  loop {
    if let Some(status) = rtwiki_lib::features::backup::live_restore_status(Some(operation_id)) {
      if status.state() == expected {
        break;
      }
    }
    assert!(
      std::time::Instant::now() < deadline,
      "restore {operation_id} never reached state {expected}"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
  if expected == "succeeded" || expected == "failed" {
    // The supervisor records the settlement just before it releases the
    // process-wide slot (after writing the durable record). Drain it so the
    // next test in this binary starts with a free slot.
    while rtwiki_lib::features::backup::live_restore_status(None).is_some() {
      assert!(
        std::time::Instant::now() < deadline,
        "restore slot was never released"
      );
      tokio::time::sleep(Duration::from_millis(5)).await;
    }
  }
}

async fn post_restore(fx: &Fixture, token: Option<&str>, body: &Value) -> HttpResponse {
  send(
    &fx.router,
    Method::POST,
    &url("/api/backup/restore"),
    Some("application/json"),
    token,
    &body.to_string(),
  )
  .await
}
