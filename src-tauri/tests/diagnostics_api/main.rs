//! Phase 5 Round C diagnostics-route tests: oneshot against
//! `build_router` with a temp DB. Mirrors the Bun suites
//! `tests/client-errors.test.ts` and `tests/client-debug-events.test.ts`
//! at the route layer: Bun's exact refusal order and bodies
//! (same-origin → media type → size → rate limit → parse → schema),
//! the 8 KiB / 32 KiB caps at and over the boundary, token scrubbing,
//! strict debug-batch validation, rolling rate limits, the 405s, and
//! the on-disk JSONL shape of `logs/rtwiki-debug.jsonl` (including
//! bounded rotation). No listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod client_errors;
mod debug_events;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{FileLogger, LogContext, Logger, LoggerOptions, SharedLogger};
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::system::diagnostics::{
  DebugEventSink, RotatingDebugEventSink, SharedDebugEventSink,
};
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const TOKEN: &str = "test-shutdown-token-abc123";

// ---------------------------------------------------------------------------
// Test doubles (Bun's MemoryLogger / MemorySink)
// ---------------------------------------------------------------------------

type LogLine = (String, String, Vec<(String, Value)>);

#[derive(Default)]
struct MemoryLogger {
  lines: Mutex<Vec<LogLine>>,
}

impl MemoryLogger {
  fn push(&self, level: &str, message: &str, context: LogContext<'_>) {
    self.lines.lock().expect("logger lock").push((
      level.to_string(),
      message.to_string(),
      context
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect(),
    ));
  }

  fn client_error_contexts(&self) -> Vec<Vec<(String, Value)>> {
    self
      .lines
      .lock()
      .expect("logger lock")
      .iter()
      .filter(|(_, message, _)| message == "Client error report")
      .map(|(_, _, context)| context.clone())
      .collect()
  }

  fn serialized(&self) -> String {
    self
      .lines
      .lock()
      .expect("logger lock")
      .iter()
      .map(|(level, message, context)| {
        let mut obj = serde_json::Map::new();
        obj.insert("level".to_string(), json!(level));
        obj.insert("message".to_string(), json!(message));
        for (k, v) in context {
          obj.insert(k.clone(), v.clone());
        }
        Value::Object(obj).to_string()
      })
      .collect::<Vec<_>>()
      .join("\n")
  }
}

impl Logger for MemoryLogger {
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

#[derive(Default)]
struct MemorySink {
  records: Mutex<Vec<Value>>,
}

impl MemorySink {
  fn records(&self) -> Vec<Value> {
    self.records.lock().expect("sink lock").clone()
  }
}

impl DebugEventSink for MemorySink {
  fn append(&self, event: &Value) {
    self.records.lock().expect("sink lock").push(event.clone());
  }
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct Fixture {
  _temp: common::TempDir,
  _worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
  logger: Arc<MemoryLogger>,
  sink: Arc<MemorySink>,
}

fn make_fixture() -> Fixture {
  make_fixture_with_host("127.0.0.1")
}

fn make_fixture_with_host(host: &str) -> Fixture {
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
      host: Some(host.to_string()),
      port: Some(8080),
    },
  );
  let logger = Arc::new(MemoryLogger::default());
  let sink = Arc::new(MemorySink::default());
  let shared_logger: SharedLogger = logger.clone();
  let shared_sink: SharedDebugEventSink = sink.clone();
  let state = Arc::new(
    AppState::new(config, web_dir, worker.clone(), shared_logger)
      .with_shutdown_token(TOKEN)
      .with_debug_event_sink(shared_sink),
  );
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    _worker: worker,
    _state: state,
    router,
    logger,
    sink,
  }
}

struct Response {
  status: StatusCode,
  #[allow(dead_code)]
  headers: HeaderMap,
  body: String,
}

async fn send(
  router: &axum::Router,
  method: Method,
  uri: &str,
  headers: &[(&str, &str)],
  body: &str,
) -> Response {
  let mut builder = Request::builder().method(method).uri(uri);
  builder = builder.header("host", HOST);
  for (name, value) in headers {
    builder = builder.header(*name, *value);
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

async fn post_raw(router: &axum::Router, path: &str, content_type: &str, body: &str) -> Response {
  send(
    router,
    Method::POST,
    &url(path),
    &[(header::CONTENT_TYPE.as_str(), content_type)],
    body,
  )
  .await
}

async fn post_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  post_raw(router, path, "application/json", &body.to_string()).await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

fn valid_report() -> Value {
  json!({
    "event": "window_error",
    "pageType": "rich",
    "component": "TestComponent",
    "errorName": "TypeError",
    "errorMessage": "An unexpected browser error occurred.",
    "stackLocation": "index.js:1:2",
    "correlationId": "abcd1234",
    "clientTimestamp": "2024-01-01T00:00:00.000Z"
  })
}

fn valid_batch() -> Value {
  json!({
    "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    "events": [{
      "ts": 1700000000000u64,
      "cat": "editor",
      "evt": "editor_transaction",
      "pageId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d01",
      "field": "html",
      "rev": 4,
      "len": 220,
      "hash": "deadbeef"
    }]
  })
}

/// Pads a JSON object body with insignificant whitespace to exactly
/// `target` bytes (whitespace before the closing brace).
fn padded_to(base: &str, target: usize) -> String {
  assert!(
    base.len() <= target,
    "base {} over target {target}",
    base.len()
  );
  let spaces = target - base.len();
  format!("{}{}}}", &base[..base.len() - 1], " ".repeat(spaces))
}

fn context_value(context: &[(String, Value)], key: &str) -> Option<Value> {
  context
    .iter()
    .find(|(k, _)| k == key)
    .map(|(_, v)| v.clone())
}
