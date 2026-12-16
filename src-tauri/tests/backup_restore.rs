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

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{LogContext, Logger, SharedLogger};
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::backup::{
  create_backup, perform_restore, perform_restore_with, pre_restore_path, BackupOutcome,
  BackupSlot, RealRestoreFileOps, RestoreFailure, RestoreFileOps, RestoreOutcome,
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
fn test_guard() -> std::sync::MutexGuard<'static, ()> {
  static GUARD: Mutex<()> = Mutex::new(());
  GUARD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
  let router = build_router(state.clone());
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
  let mut builder = Request::builder().method(method).uri(uri).header("host", HOST);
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

async fn post_restore(
  fx: &Fixture,
  token: Option<&str>,
  body: &Value,
) -> HttpResponse {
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

// ---------------------------------------------------------------------------
// Injected filesystem failures (Bun's mock.module seam)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyFailure {
  /// The destination is never created.
  BeforeCreating,
  /// The destination is created and partly written, as a full disk does.
  AfterPartialWrite,
}

struct FaultyOps {
  inner: RealRestoreFileOps,
  copy_failure: Option<CopyFailure>,
  fail_rollback: bool,
  corrupt_after_rollback: bool,
}

impl FaultyOps {
  fn new(copy_failure: Option<CopyFailure>) -> Self {
    Self {
      inner: RealRestoreFileOps,
      copy_failure,
      fail_rollback: false,
      corrupt_after_rollback: false,
    }
  }
}

impl RestoreFileOps for FaultyOps {
  fn exists(&self, path: &Path) -> bool {
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    let is_preserved = from
      .file_name()
      .map(|name| name.to_string_lossy().starts_with("rtwiki.pre-restore-"))
      .unwrap_or(false);
    if is_preserved && self.fail_rollback {
      return Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "forced rollback rename failure",
      ));
    }
    self.inner.rename(from, to)?;
    if is_preserved && self.corrupt_after_rollback {
      // A rename that "succeeds" but leaves an unusable file: the reopen must
      // be reported, never swallowed.
      let truncated = std::fs::read(to).expect("read rolled-back db");
      std::fs::write(to, &truncated[..200.min(truncated.len())]).expect("truncate");
    }
    Ok(())
  }

  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    match self.copy_failure {
      None => self.inner.copy(from, to),
      Some(CopyFailure::BeforeCreating) => Err(io::Error::new(
        io::ErrorKind::Other,
        "ENOSPC: no space left on device",
      )),
      Some(CopyFailure::AfterPartialWrite) => {
        self.inner.copy(from, to)?;
        let written = std::fs::read(to).expect("read copy");
        std::fs::write(to, &written[..200.min(written.len())]).expect("truncate copy");
        Err(io::Error::new(
          io::ErrorKind::Other,
          "ENOSPC: no space left on device",
        ))
      }
    }
  }

  fn remove_file(&self, path: &Path) -> io::Result<()> {
    self.inner.remove_file(path)
  }
}

/// Records sidecar renames and pretends `-wal`/`-shm` exist, so the defensive
/// sidecar move is exercised even though SQLite deletes them on clean close.
struct RecordingOps {
  inner: RealRestoreFileOps,
  renamed: Mutex<Vec<(PathBuf, PathBuf)>>,
}

impl RecordingOps {
  fn new() -> Self {
    Self {
      inner: RealRestoreFileOps,
      renamed: Mutex::new(Vec::new()),
    }
  }

  fn is_sidecar(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with("-wal") || text.ends_with("-shm")
  }
}

impl RestoreFileOps for RecordingOps {
  fn exists(&self, path: &Path) -> bool {
    if Self::is_sidecar(path) {
      return true;
    }
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    self
      .renamed
      .lock()
      .expect("rename lock")
      .push((from.to_path_buf(), to.to_path_buf()));
    if Self::is_sidecar(from) {
      std::fs::write(to, b"sidecar")?;
      return Ok(());
    }
    self.inner.rename(from, to)
  }

  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    self.inner.copy(from, to)
  }

  fn remove_file(&self, path: &Path) -> io::Result<()> {
    self.inner.remove_file(path)
  }
}

// ---------------------------------------------------------------------------
// Route: success and refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn restore_route_swaps_the_database_keeps_the_backup_and_requests_shutdown() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Alpha").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");

  // Change the wiki after the backup, so the restore is visibly a rollback.
  insert_page(&fx.worker, "p2", "After").await;
  assert_eq!(page_titles(&fx.database_path()), ["After", "Alpha"]);

  let token = fx.state.shutdown_token.clone();
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  let preserved = body["preRestore"].as_str().expect("preRestore path");
  assert!(preserved.contains("rtwiki.pre-restore-"));
  assert!(preserved.ends_with("rtwiki.sqlite"));

  // The database is now the backup's content, the backup file survives, and
  // the previous database is kept aside.
  assert_eq!(page_titles(&fx.database_path()), ["Alpha"]);
  assert_eq!(std::fs::read(&backup).expect("backup still there"), backup_bytes);
  assert!(Path::new(preserved).exists());
  assert_eq!(page_titles(Path::new(preserved)), ["After", "Alpha"]);
  // The route requested shutdown (Bun's fire-and-forget coordinator call).
  assert!(fx.state.shutdown_signal.is_cancelled());
  // Left closed for the shutdown that follows, exactly as Bun leaves it.
  assert!(fx.worker.is_shutdown());
  assert_eq!(fx.logger.count("info", "restore_written"), 1);
  assert_eq!(fx.logger.count("info", "restore_accepted"), 1);
}

#[tokio::test]
async fn restore_route_refusals_match_bun() {
  let _guard = test_guard();

  // 503: empty data directory, checked before the token.
  let empty = make_fixture_with(true);
  let token = empty.state.shutdown_token.clone();
  let response = post_restore(&empty, Some(&token), &json!({"file": "x"})).await;
  assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
  assert_eq!(response.json(), json!({"error": "Backup is unavailable"}));

  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  // 403: token first, before the body.
  for refused in [None, Some("wrong")] {
    let response = post_restore(&fx, refused, &json!({"file": "x"})).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert_eq!(response.json(), json!({"error": "Invalid shutdown token"}));
  }

  // 400: body and filename.
  let response = send(
    &fx.router,
    Method::POST,
    &url("/api/backup/restore"),
    Some("application/json"),
    Some(&token),
    "",
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Empty request body"}));

  for body in [json!({}), json!({"file": ""}), json!({"file": 7})] {
    let response = post_restore(&fx, Some(&token), &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(response.json(), json!({"error": "A backup file is required"}));
  }

  // 409: an invalid candidate (Bun answers every restore failure at 409).
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "invalid", "outcome": {"ok": false, "reason": "not-a-file"}}})
  );
  // The database was not touched and is still usable.
  insert_page(&fx.worker, "still", "Usable").await;
  assert!(!fx.state.shutdown_signal.is_cancelled());
  assert_eq!(fx.logger.count("warn", "restore_refused"), 1);
}

// ---------------------------------------------------------------------------
// The swap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn restore_moves_the_database_and_its_wal_sidecars_aside() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let ops = RecordingOps::new();
  let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    now,
    &ops,
    DEADLINE,
  )
  .await;
  let RestoreOutcome::Ok {
    pre_restore_path: preserved,
  } = outcome
  else {
    panic!("expected success: {outcome:?}");
  };
  assert_eq!(preserved, pre_restore_path(&fx.data_dir(), now));

  let renamed: Vec<(PathBuf, PathBuf)> = ops.renamed.lock().expect("renames").clone();
  let suffixes: Vec<String> = renamed
    .iter()
    .map(|(from, to)| {
      let from = from.to_string_lossy();
      let suffix = if from.ends_with("-wal") {
        "-wal"
      } else if from.ends_with("-shm") {
        "-shm"
      } else {
        ""
      };
      assert!(
        to.to_string_lossy().contains("rtwiki.pre-restore-"),
        "moved under the pre-restore base name: {to:?}"
      );
      suffix.to_string()
    })
    .collect();
  assert_eq!(suffixes, ["", "-wal", "-shm"]);
  assert!(preserved.exists());
  // The restored database serves the backup's content.
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn a_partial_copy_rolls_back_keeps_the_backup_and_reopens_the_database() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");
  insert_page(&fx.worker, "p2", "After").await;

  let ops = FaultyOps::new(Some(CopyFailure::AfterPartialWrite));
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
    &ops,
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("ENOSPC"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected swap-failed: {other:?}"),
  }

  // The live database is the previous one (truncated copy gone) and usable
  // through the same handle -- the service reopened it itself.
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(!fx.worker.is_shutdown());
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("worker usable after rollback");

  // The backup was never consumed.
  assert_eq!(std::fs::read(&backup).expect("backup"), backup_bytes);
  assert_eq!(fx.logger.count("error", "restore_rollback"), 1);
}

#[tokio::test]
async fn a_copy_that_never_creates_the_destination_also_rolls_back() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;

  let ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
    &ops,
    DEADLINE,
  )
  .await;
  assert!(matches!(outcome, RestoreOutcome::Err(RestoreFailure::SwapFailed { .. })));
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(!fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_failed_rollback_leaves_the_database_closed_and_says_so() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;

  let mut ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  ops.fail_rollback = true;
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
    &ops,
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail,
      reopen_error,
    }) => {
      assert!(detail.contains("Rollback failed"), "{detail}");
      assert!(detail.contains("Database left closed"), "{detail}");
      assert_eq!(*reopen_error, None);
    }
    other => panic!("expected swap-failed: {other:?}"),
  }
  // Deliberately left closed: reopening could create an empty database over
  // the preserved copy.
  assert!(fx.worker.is_shutdown());
  assert!(fx
    .worker
    .submit(|_| Ok(()))
    .await
    .expect_err("closed")
    .to_string()
    .contains("shut down"));
  assert_eq!(fx.logger.count("error", "restore_rollback_failed"), 1);
}

#[tokio::test]
async fn a_reopen_failure_after_a_successful_rollback_is_surfaced() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  take_backup(&fx).await;

  let mut ops = FaultyOps::new(Some(CopyFailure::BeforeCreating));
  ops.corrupt_after_rollback = true;
  let outcome = perform_restore_with(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
    &ops,
    DEADLINE,
  )
  .await;
  match &outcome {
    RestoreOutcome::Err(RestoreFailure::SwapFailed {
      reopen_error, ..
    }) => assert!(reopen_error.is_some(), "{reopen_error:?}"),
    other => panic!("expected swap-failed: {other:?}"),
  }
  assert_eq!(fx.logger.count("error", "restore_reopen_failed"), 1);
  assert!(fx.worker.is_shutdown());
}

#[tokio::test]
async fn a_second_restore_of_the_same_slot_is_possible() {
  let _guard = test_guard();
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let first = perform_restore(
    &fx.worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
  )
  .await;
  assert!(first.is_ok(), "{first:?}");

  // A fresh worker stands in for the process Bun's user restarts.
  let worker = Arc::new(
    DbWorker::start_blocking(
      fx.database_path(),
      fx.data_dir().join("attachments"),
      shared_logger(&fx.logger),
    )
    .expect("reopen"),
  );
  let second = perform_restore(
    &worker,
    &fx.data_dir(),
    "rtwiki-backup-daily",
    shared_logger(&fx.logger).as_ref(),
    chrono::Utc::now(),
  )
  .await;
  assert!(second.is_ok(), "{second:?}");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

#[tokio::test]
async fn restore_brings_settings_back_from_the_backup() {
  let _guard = test_guard();
  let fx = make_fixture();
  exec(
    &fx.worker,
    "UPDATE settings SET value = '\"quit\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  take_backup(&fx).await;
  exec(
    &fx.worker,
    "UPDATE settings SET value = '\"minimize\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  assert_eq!(
    setting_value(&fx.database_path(), "desktop.closeBehavior").as_deref(),
    Some("\"minimize\"")
  );

  let token = fx.state.shutdown_token.clone();
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  // A backup is a full workspace snapshot: settings are restored too.
  assert_eq!(
    setting_value(&fx.database_path(), "desktop.closeBehavior").as_deref(),
    Some("\"quit\"")
  );
}
