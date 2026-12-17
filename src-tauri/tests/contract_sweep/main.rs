//! Phase 4 task 14 contract sweep: for every migrated route
//! (pages CRUD/batch/trash/restore/revisions/conversion/diagrams,
//! recovery operations, /health, /openapi.json, /api/ai/tools),
//! assert the shared HTTP envelope — status, `Content-Type:
//! application/json`, the secure-header set, the `/api/*`
//! `Cache-Control: no-store` gap-filler (and its absence outside
//! `/api/*`) — plus the `{error}` / `{error, code}` body shapes on
//! failures. Exact per-route bodies and messages are asserted in
//! `pages_api.rs` / `diagram_api.rs` / `http_infra.rs`; this sweep
//! proves no migrated route escapes the common contract. Oneshot
//! against `build_router` with a temp DB; no listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod deferred;
mod diagram;
mod infra;
mod pages;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const MISSING: &str = "00000000-0000-4000-8000-000000000000";

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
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
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    common::test_logger(),
  ));
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    worker,
    _state: state,
    router,
  }
}

struct Response {
  status: StatusCode,
  headers: HeaderMap,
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
  let headers = response.headers().clone();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024),
  )
  .await
  .expect("collect must not time out")
  .expect("collect body");
  Response {
    status,
    headers,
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

fn header_str<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
  response.headers.get(name).and_then(|v| v.to_str().ok())
}

/// The shared envelope every migrated route must carry. `api`
/// selects the `/api/*` no-store expectation; outside `/api/*`
/// the gap-filler must not fire.
fn assert_envelope(res: &Response, api: bool, label: &str) {
  assert_eq!(
    header_str(res, "content-type"),
    Some("application/json"),
    "{label}: content-type"
  );
  assert_eq!(
    header_str(res, "x-content-type-options"),
    Some("nosniff"),
    "{label}: x-content-type-options"
  );
  assert_eq!(
    header_str(res, "x-frame-options"),
    Some("DENY"),
    "{label}: x-frame-options"
  );
  assert_eq!(
    header_str(res, "referrer-policy"),
    Some("no-referrer"),
    "{label}: referrer-policy"
  );
  if api {
    assert_eq!(
      header_str(res, "cache-control"),
      Some("no-store"),
      "{label}: /api cache-control"
    );
  } else {
    assert_ne!(
      header_str(res, "cache-control"),
      Some("no-store"),
      "{label}: no-store must not leak outside /api/*"
    );
  }
}

fn assert_error(res: &Response, status: StatusCode, api: bool, label: &str) {
  assert_eq!(res.status, status, "{label}: {}", res.body);
  assert_envelope(res, api, label);
  let body = json_body(res);
  assert!(
    body["error"].is_string(),
    "{label}: error body must carry a string error: {body}"
  );
}

fn assert_ok(res: &Response, status: StatusCode, api: bool, label: &str) {
  assert_eq!(res.status, status, "{label}: {}", res.body);
  assert_envelope(res, api, label);
}

async fn create_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/pages", &body).await;
  assert_eq!(res.status, StatusCode::CREATED, "create: {}", res.body);
  json_body(&res)["page"].clone()
}

async fn seed_setting(worker: &DbWorker, key: &str, value: &str) {
  let key = key.to_string();
  let value = value.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
      )?;
      Ok(())
    })
    .await
    .expect("seed setting");
}
