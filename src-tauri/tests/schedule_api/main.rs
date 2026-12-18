//! Phase 5 Round A schedule-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Mirrors the Bun schedule behaviour in
//! `src/server/routes/{schedule,schedule-presets}.ts` and
//! `tests/{request-limits,destructive-confirmation}.test.ts` at the
//! route layer: entries/reminders CRUD, Zod first-issue validation
//! (probed messages, field order, superRefine rules), presets CRUD,
//! apply add/replace (incl. the `?confirm=permanent` gate and the
//! unqualified replace deletes), and the 1 MiB body ceiling at its
//! exact boundary. OpenAPI/manifest parity compares against the
//! committed Phase 0 capture slices. No listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod entries;
mod errors;
mod limits;
mod manifest;
mod presets;
mod reminders;
mod updates;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use rtwiki_lib::core::config::{
  create_config, CreateConfigOverrides, MAX_SCHEDULE_JSON_BODY_BYTES,
};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(15);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const DEFAULT_PERIOD_NOTIFICATIONS: &str =
  r#"{"enabled":true,"start":true,"fiveMinBefore":true,"customOffsets":[]}"#;

struct Fixture {
  _temp: common::TempDir,
  /// The data directory the app config points at (`<temp>/base/data`); the
  /// worker's database is elsewhere, which the snapshot tests prove does not
  /// matter -- the snapshot target is the configured backups directory.
  data_dir: PathBuf,
  worker: Arc<DbWorker>,
  logger: common::CapturingLogger,
  _state: Arc<AppState>,
  router: axum::Router,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(
    web_dir.join("index.html"),
    "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
  )
  .expect("index");
  let db_path = temp.join("data").join("rtwiki.sqlite");
  let attachments_dir = temp.join("data").join("attachments");
  let worker = Arc::new(
    DbWorker::start_blocking(db_path, attachments_dir, common::test_logger())
      .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let data_dir = config.data_dir.clone();
  // The DB worker keeps the console logger; AppState's is captured so the
  // 500 tests can assert the typed detail reached the server log.
  let logger = common::CapturingLogger::default();
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    logger.shared(),
  ));
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    data_dir,
    worker,
    logger,
    _state: state,
    router,
  }
}

struct Response {
  status: StatusCode,
  body: String,
}

async fn send(
  router: &axum::Router,
  method: Method,
  uri: &str,
  content_type: Option<&str>,
  body: &str,
) -> Response {
  let mut builder = Request::builder().method(method).uri(uri);
  builder = builder.header("host", HOST);
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  let request = builder
    .body(Body::from(body.to_string()))
    .expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  Response {
    status,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

fn url(path: &str) -> String {
  format!("{ORIGIN}{path}")
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, &url(path), None, "").await
}

async fn post_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  send(
    router,
    Method::POST,
    &url(path),
    Some("application/json"),
    &body.to_string(),
  )
  .await
}

async fn patch_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  send(
    router,
    Method::PATCH,
    &url(path),
    Some("application/json"),
    &body.to_string(),
  )
  .await
}

async fn delete(router: &axum::Router, path: &str) -> Response {
  send(router, Method::DELETE, &url(path), None, "").await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

fn weekly_entry() -> Value {
  json!({
    "recurrenceKind": "weekly",
    "title": "Mathematics",
    "weekdays": [1, 3, 5],
    "startTime": "08:00",
    "endTime": "09:00",
  })
}

async fn create_entry_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/schedule/entries", &body).await;
  assert_eq!(
    res.status,
    StatusCode::CREATED,
    "create entry: {}",
    res.body
  );
  json_body(&res)["entry"].clone()
}

async fn create_reminder_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/schedule/reminders", &body).await;
  assert_eq!(
    res.status,
    StatusCode::CREATED,
    "create reminder: {}",
    res.body
  );
  json_body(&res)["reminder"].clone()
}

async fn entry_count(router: &axum::Router) -> usize {
  let res = get(router, "/api/schedule/entries").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  json_body(&res)["entries"]
    .as_array()
    .expect("entries")
    .len()
}

async fn reminder_count(router: &axum::Router) -> usize {
  let res = get(router, "/api/schedule/reminders").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  json_body(&res)["reminders"]
    .as_array()
    .expect("reminders")
    .len()
}

// ---------------------------------------------------------------------------
// Entries CRUD
// ---------------------------------------------------------------------------
