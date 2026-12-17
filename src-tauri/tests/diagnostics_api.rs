//! Phase 5 Round C diagnostics-route tests: oneshot against
//! `build_router` with a temp DB. Mirrors the Bun suites
//! `tests/client-errors.test.ts` and `tests/client-debug-events.test.ts`
//! at the route layer: Bun's exact refusal order and bodies
//! (same-origin → media type → size → rate limit → parse → schema),
//! the 8 KiB / 32 KiB caps at and over the boundary, token scrubbing,
//! strict debug-batch validation, rolling rate limits, the 405s, and
//! the on-disk JSONL shape of `logs/rtwiki-debug.jsonl` (including
//! bounded rotation). No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::logging::{
  FileLogger, LogContext, Logger, LoggerOptions, SharedLogger,
};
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

#[derive(Default)]
struct MemoryLogger {
  lines: Mutex<Vec<(String, String, Vec<(String, Value)>)>>,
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
  let router = build_router(state.clone());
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
  let bytes = timeout(TIMEOUT, axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024))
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

async fn post_raw(
  router: &axum::Router,
  path: &str,
  content_type: &str,
  body: &str,
) -> Response {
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
  assert!(base.len() <= target, "base {} over target {target}", base.len());
  let spaces = target - base.len();
  format!("{}{}}}", &base[..base.len() - 1], " ".repeat(spaces))
}

fn context_value(context: &[(String, Value)], key: &str) -> Option<Value> {
  context.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

// ---------------------------------------------------------------------------
// Client errors
// ---------------------------------------------------------------------------

#[tokio::test]
async fn client_error_accepts_valid_report_and_logs_it() {
  let fx = make_fixture();
  let res = post_json(&fx.router, "/api/client-errors", &valid_report()).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "id": "abcd1234"}));

  let contexts = fx.logger.client_error_contexts();
  assert_eq!(contexts.len(), 1);
  let ctx = &contexts[0];
  assert_eq!(context_value(ctx, "event"), Some(json!("client_error")));
  assert_eq!(context_value(ctx, "correlationId"), Some(json!("abcd1234")));
  assert_eq!(context_value(ctx, "report"), Some(json!("window_error")));
  assert_eq!(context_value(ctx, "pageType"), Some(json!("rich")));
  assert_eq!(context_value(ctx, "component"), Some(json!("TestComponent")));
}

#[tokio::test]
async fn client_error_refusals_match_bun_bodies() {
  let fx = make_fixture();
  // Non-JSON content type: Bun's diagnostics-specific 400.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "text/plain",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Expected application/json"}));

  // Malformed JSON.
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", "{ definitely not json").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));

  // Empty body: JSON.parse('') throws in Bun → Invalid JSON (not the
  // shared reader's "Empty request body").
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", "").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));

  // Schema violations answer the one generic body.
  let mut bad_event = valid_report();
  bad_event["event"] = json!("not_a_real_event");
  let res = post_json(&fx.router, "/api/client-errors", &bad_event).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid report"}));

  let mut bad_id = valid_report();
  bad_id["correlationId"] = json!("bad id!!");
  let res = post_json(&fx.router, "/api/client-errors", &bad_id).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid report"}));

  assert!(fx.logger.client_error_contexts().is_empty(), "nothing logged");
}

#[tokio::test]
async fn client_error_body_cap_boundary() {
  let fx = make_fixture();
  let base = valid_report().to_string();
  // Exactly at the 8 KiB cap: accepted.
  let at_cap = padded_to(&base, 8 * 1024);
  assert_eq!(at_cap.len(), 8 * 1024);
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", &at_cap).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  // One byte over: refused before parsing.
  let over = padded_to(&base, 8 * 1024 + 1);
  let res = post_raw(&fx.router, "/api/client-errors", "application/json", &over).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Payload too large"}));

  // Bun's oversized-schema case: valid JSON, schema-invalid, but the
  // size gate fires first (413, not 400).
  let mut oversized = valid_report();
  oversized["stackLocation"] = json!("x".repeat(9000));
  let res = post_json(&fx.router, "/api/client-errors", &oversized).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);

  // Declared Content-Length over the cap refuses before reading,
  // even with a tiny actual body.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::CONTENT_LENGTH.as_str(), "99999"),
    ],
    &base,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Payload too large"}));
}

#[tokio::test]
async fn client_error_strips_unknown_fields_and_scrubs() {
  let fx = make_fixture();
  let mut report = valid_report();
  report["evil"] = json!("arbitrary-context");
  report["pageTitle"] = json!("SECRET PAGE TITLE");
  report["component"] = json!(format!("Comp {TOKEN} tail\u{1}  spaced"));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let logged = fx.logger.serialized();
  assert!(!logged.contains("evil"), "{logged}");
  assert!(!logged.contains("arbitrary-context"), "{logged}");
  assert!(!logged.contains("SECRET PAGE TITLE"), "{logged}");
  assert!(!logged.contains(TOKEN), "{logged}");
  assert!(logged.contains("[redacted]"), "{logged}");
  // Control characters and excess whitespace collapse (scrubField).
  let contexts = fx.logger.client_error_contexts();
  assert_eq!(
    context_value(&contexts[0], "component"),
    Some(json!("Comp [redacted] tail spaced"))
  );
}

#[tokio::test]
async fn client_error_cross_origin_refused() {
  let fx = make_fixture();
  // Fetch-metadata refusal: the app-wide origin guard answers in
  // production shape (403 with code), before the handler runs.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      ("sec-fetch-site", "cross-site"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert_eq!(json_body(&res)["code"], json!("forbidden"));

  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-errors"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "https://evil.example"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert!(fx.logger.client_error_contexts().is_empty());
}

#[tokio::test]
async fn client_error_same_origin_on_non_loopback_host() {
  // Bun's isSameOrigin derives the origin from the request URL (no
  // hardcoded loopback): with the configured host set accordingly,
  // a matching Origin on a non-loopback host is accepted.
  let fx = make_fixture_with_host("192.168.0.22");
  let res = send(
    &fx.router,
    Method::POST,
    "http://192.168.0.22:8080/api/client-errors",
    &[
      ("host", "192.168.0.22:8080"),
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "http://192.168.0.22:8080"),
    ],
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}

#[tokio::test]
async fn client_error_rate_limit() {
  let fx = make_fixture();
  for i in 0..20 {
    let mut report = valid_report();
    report["correlationId"] = json!(format!("rate{i:02}"));
    let res = post_json(&fx.router, "/api/client-errors", &report).await;
    assert_eq!(res.status, StatusCode::OK, "report {i}: {}", res.body);
  }
  let res = post_json(&fx.router, "/api/client-errors", &valid_report()).await;
  assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Too many reports"}));
}

#[tokio::test]
async fn client_error_method_and_path_refusals() {
  let fx = make_fixture();
  let res = send(&fx.router, Method::GET, &url("/api/client-errors"), &[], "").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Method not allowed"}));

  let res = send(&fx.router, Method::PUT, &url("/api/client-errors"), &[], "").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);

  // No endpoint can read logs over HTTP.
  let res = post_json(&fx.router, "/api/client-errors/logs", &valid_report()).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  let res = send(&fx.router, Method::GET, &url("/logs/rtwiki.log"), &[], "").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn client_error_validation_edges() {
  let fx = make_fixture();
  // pageType defaults to 'unknown' in the log line.
  let mut report = valid_report();
  report.as_object_mut().expect("object").remove("pageType");
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let contexts = fx.logger.client_error_contexts();
  assert_eq!(context_value(&contexts[0], "pageType"), Some(json!("unknown")));

  // Present-but-null optional fields refuse (probed Zod behaviour).
  for key in ["pageType", "component", "clientTimestamp"] {
    let mut bad = valid_report();
    bad[key] = Value::Null;
    let res = post_json(&fx.router, "/api/client-errors", &bad).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{key}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Invalid report"}));
  }

  // Datetime: Z-suffixed valid passes; offset and impossible dates refuse.
  for (ts, ok) in [
    ("2024-01-01T00:00:00Z", true),
    ("2024-01-01T00:00:00+02:00", false),
    ("2024-02-30T00:00:00Z", false),
    ("2024-01-01", false),
  ] {
    let mut report = valid_report();
    report["clientTimestamp"] = json!(ts);
    let res = post_json(&fx.router, "/api/client-errors", &report).await;
    assert_eq!(res.status == StatusCode::OK, ok, "{ts}: {}", res.body);
  }

  // Code-point lengths: 100 astral characters pass, 101 refuse.
  let mut report = valid_report();
  report["component"] = json!("\u{1F600}".repeat(100));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let mut report = valid_report();
  report["component"] = json!("\u{1F600}".repeat(101));
  let res = post_json(&fx.router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn client_error_written_to_log_file_shape() {
  // The production wiring: FileLogger → logs/rtwiki.log, one JSONL
  // line per report with the token scrubbed before it lands.
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(web_dir.join("index.html"), "<html></html>").expect("index");
  let worker = Arc::new(
    DbWorker::start_blocking(
      temp.join("data/rtwiki.sqlite"),
      temp.join("data/attachments"),
      common::test_logger(),
    )
    .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let log_path = temp.join("logs/rtwiki.log");
  let file_logger: SharedLogger = Arc::new(FileLogger::new(
    log_path.clone(),
    LoggerOptions {
      max_bytes: 1_000_000,
      max_rotated_files: 3,
    },
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker, file_logger).with_shutdown_token(TOKEN),
  );
  let router = build_router(state);
  let mut report = valid_report();
  report["component"] = json!(format!("Comp {TOKEN}"));
  let res = post_json(&router, "/api/client-errors", &report).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let text = std::fs::read_to_string(&log_path).expect("log file exists");
  assert!(!text.contains(TOKEN), "token must never reach the log file: {text}");
  let line = text
    .lines()
    .find(|l| l.contains("\"client_error\""))
    .expect("client_error line in log file");
  let parsed: Value = serde_json::from_str(line).expect("log line is JSON");
  assert_eq!(parsed["level"], json!("warn"));
  assert_eq!(parsed["message"], json!("Client error report"));
  assert_eq!(parsed["event"], json!("client_error"));
  assert_eq!(parsed["correlationId"], json!("abcd1234"));
  assert_eq!(parsed["component"], json!("Comp [redacted]"));
  assert!(parsed["timestamp"].is_string());
}

// ---------------------------------------------------------------------------
// Client debug events
// ---------------------------------------------------------------------------

#[tokio::test]
async fn debug_events_accept_valid_batch_with_session_merged() {
  let fx = make_fixture();
  let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 1}));

  let records = fx.sink.records();
  assert_eq!(records.len(), 1);
  let record = &records[0];
  assert_eq!(record["evt"], json!("editor_transaction"));
  assert_eq!(record["session"], json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d"));
  assert_eq!(record["cat"], json!("editor"));
  assert_eq!(record["pageId"], json!("0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d01"));
  assert_eq!(record["rev"], json!(4));
  // Session is merged last, after the event fields (Bun spread order).
  let keys: Vec<&str> = record
    .as_object()
    .expect("record object")
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(keys.last(), Some(&"session"));
}

#[tokio::test]
async fn debug_events_refusals_match_bun_bodies() {
  let fx = make_fixture();
  // Cross-origin: refused by the app guard, nothing persisted.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/client-debug-events"),
    &[
      (header::CONTENT_TYPE.as_str(), "application/json"),
      (header::ORIGIN.as_str(), "https://evil.example"),
    ],
    &valid_batch().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert!(fx.sink.records().is_empty());

  // Non-JSON content type and malformed body.
  let res = post_raw(
    &fx.router,
    "/api/client-debug-events",
    "text/plain",
    &valid_batch().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Expected application/json"}));

  let res = post_raw(&fx.router, "/api/client-debug-events", "application/json", "{ not json").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));

  // Strict schema: unknown event fields reject and never persist.
  let mut batch = valid_batch();
  batch["events"][0]["pageTitle"] = json!("SECRET PAGE TITLE");
  batch["events"][0]["domText"] = json!("SECRET DOM TEXT");
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid batch"}));
  assert!(fx.sink.records().is_empty());

  // Unknown batch-level fields reject too (strictObject envelope).
  let mut batch = valid_batch();
  batch["evil"] = json!(1);
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert!(fx.sink.records().is_empty());
}

#[tokio::test]
async fn debug_events_body_cap_boundary() {
  let fx = make_fixture();
  let base = valid_batch().to_string();
  let at_cap = padded_to(&base, 32 * 1024);
  assert_eq!(at_cap.len(), 32 * 1024);
  let res = post_raw(&fx.router, "/api/client-debug-events", "application/json", &at_cap).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let over = padded_to(&base, 32 * 1024 + 1);
  let res = post_raw(&fx.router, "/api/client-debug-events", "application/json", &over).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Payload too large"}));

  // Bun's oversized-batch case: 100 maximal events exceed 32 KiB and
  // refuse at the size gate, before parsing/validation.
  let event = json!({
    "ts": 1700000000000u64, "cat": "navigation", "evt": "nav_session_invalid_discarded",
    "pageId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d01",
    "targetId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d02",
    "tabId": "0f0a7c1e-8d21-4c9a-b2e3-5f6a7b8c9d03",
    "field": "javascript", "rev": 999999, "gen": 999999, "len": 999999,
    "hash": "deadbeef", "durMs": 123456.789, "result": "skipped",
    "code": "x".repeat(64)
  });
  let batch = json!({
    "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    "events": (0..100).map(|_| event.clone()).collect::<Vec<_>>()
  });
  assert!(batch.to_string().len() > 32 * 1024);
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn debug_events_validation_edges() {
  let fx = make_fixture();
  let with_event = |event: Value| json!({"session": "a1b2c3d4", "events": [event]});
  // Category/name mismatch and unknown names refuse.
  for event in [
    json!({"ts": 1, "cat": "ui", "evt": "autosave_success"}),
    json!({"ts": 1, "cat": "ui", "evt": "free_form_label"}),
    json!({"ts": 0, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 1.5, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 9007199254740992u64, "cat": "ui", "evt": "ui_tab_select"}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "hash": "DEADBEEF"}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "rev": -1}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": -0.1}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "pageId": null}),
    json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select", "code": "a.b"}),
  ] {
    let res = post_json(&fx.router, "/api/client-debug-events", &with_event(event.clone())).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{event}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Invalid batch"}));
  }
  // Empty batch and short session refuse.
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "a1b2c3d4", "events": []}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &json!({"session": "a1b2c3d", "events": [{"ts": 1, "cat": "ui", "evt": "ui_tab_select"}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  // Safe-integer boundary passes.
  let res = post_json(
    &fx.router,
    "/api/client-debug-events",
    &with_event(json!({"ts": 9007199254740991u64, "cat": "ui", "evt": "ui_tab_select"})),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(fx.sink.records().len(), 1, "only the valid batch persisted");
}

#[tokio::test]
async fn debug_events_scrub_token_fields_only() {
  let fx = make_fixture();
  let batch = json!({
    "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
    "events": [{
      "ts": 1700000000000u64,
      "cat": "ui",
      "evt": "ui_context_menu_action",
      "pageId": format!("page-{TOKEN}-tail"),
      "targetId": format!("page-{TOKEN}-tail"),
      "code": "rename"
    }]
  });
  let res = post_json(&fx.router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let records = fx.sink.records();
  assert_eq!(records.len(), 1);
  let serialized = records[0].to_string();
  assert!(serialized.contains("[redacted]"), "{serialized}");
  assert_eq!(records[0]["pageId"], json!("page-[redacted]-tail"));
  // Bun's SCRUBBED_FIELDS is pageId/tabId/code only: targetId is
  // persisted verbatim (the contract, preserved not strengthened).
  assert_eq!(records[0]["targetId"], json!(format!("page-{TOKEN}-tail")));
}

#[tokio::test]
async fn debug_events_rate_limit() {
  let fx = make_fixture();
  for i in 0..120 {
    let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
    assert_eq!(res.status, StatusCode::OK, "batch {i}: {}", res.body);
  }
  let res = post_json(&fx.router, "/api/client-debug-events", &valid_batch()).await;
  assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Too many batches"}));
}

#[tokio::test]
async fn debug_events_method_refusals() {
  let fx = make_fixture();
  let res = send(&fx.router, Method::GET, &url("/api/client-debug-events"), &[], "").await;
  assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Method not allowed"}));

  let res = send(&fx.router, Method::GET, &url("/logs/rtwiki-debug.jsonl"), &[], "").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn debug_events_file_shape_and_rotation() {
  // Production wiring against a real rotating sink in a temp logs dir.
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(web_dir.join("index.html"), "<html></html>").expect("index");
  let worker = Arc::new(
    DbWorker::start_blocking(
      temp.join("data/rtwiki.sqlite"),
      temp.join("data/attachments"),
      common::test_logger(),
    )
    .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let debug_path = temp.join("logs/rtwiki-debug.jsonl");
  let sink: SharedDebugEventSink = Arc::new(RotatingDebugEventSink::new(
    debug_path.clone(),
    LoggerOptions {
      max_bytes: 1_000_000,
      max_rotated_files: 3,
    },
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker, common::test_logger())
      .with_shutdown_token(TOKEN)
      .with_debug_event_sink(sink),
  );
  let router = build_router(state);

  let mut batch = valid_batch();
  batch["events"][0]["pageId"] = json!(format!("page-{TOKEN}-tail"));
  batch["events"].as_array_mut().expect("events").push(json!({
    "ts": 1700000000001u64, "cat": "ui", "evt": "ui_tab_select"
  }));
  let res = post_json(&router, "/api/client-debug-events", &batch).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 2}));

  let text = std::fs::read_to_string(&debug_path).expect("debug log exists");
  assert!(!text.contains(TOKEN), "token must never reach the debug log: {text}");
  let lines: Vec<Value> = text
    .lines()
    .map(|l| serde_json::from_str(l).expect("JSONL line"))
    .collect();
  assert_eq!(lines.len(), 2);
  assert_eq!(lines[0]["evt"], json!("editor_transaction"));
  assert_eq!(lines[0]["pageId"], json!("page-[redacted]-tail"));
  assert_eq!(lines[0]["session"], json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d"));
  assert_eq!(lines[1]["evt"], json!("ui_tab_select"));
  assert_eq!(lines[1]["session"], json!("a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d"));
}

#[tokio::test]
async fn debug_events_rotation_is_bounded() {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  std::fs::create_dir_all(&web_dir).expect("web dir");
  std::fs::write(web_dir.join("index.html"), "<html></html>").expect("index");
  let worker = Arc::new(
    DbWorker::start_blocking(
      temp.join("data/rtwiki.sqlite"),
      temp.join("data/attachments"),
      common::test_logger(),
    )
    .expect("db worker starts"),
  );
  let config = create_config(
    &temp.join("base"),
    CreateConfigOverrides {
      host: Some("127.0.0.1".to_string()),
      port: Some(8080),
    },
  );
  let debug_path = temp.join("logs/rtwiki-debug.jsonl");
  let sink: SharedDebugEventSink = Arc::new(RotatingDebugEventSink::new(
    debug_path.clone(),
    LoggerOptions {
      max_bytes: 400,
      max_rotated_files: 2,
    },
  ));
  let state = Arc::new(
    AppState::new(config, web_dir, worker, common::test_logger())
      .with_shutdown_token(TOKEN)
      .with_debug_event_sink(sink),
  );
  let router = build_router(state);
  for _ in 0..30 {
    let res = post_json(&router, "/api/client-debug-events", &valid_batch()).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  }
  let logs = temp.join("logs");
  assert!(debug_path.exists(), "current debug log exists");
  assert!(logs.join("rtwiki-debug.1.jsonl").exists(), "first rotation exists");
  assert!(logs.join("rtwiki-debug.2.jsonl").exists(), "second rotation exists");
  assert!(
    !logs.join("rtwiki-debug.3.jsonl").exists(),
    "retention bounded at max_rotated_files=2"
  );
}

#[tokio::test]
async fn content_type_check_is_case_sensitive_like_bun() {
  let fx = make_fixture();
  // Bun: `contentType?.includes('application/json')` is case-sensitive,
  // so a differently-cased media type is refused.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "Application/JSON",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Expected application/json"}));

  // A parameterised media type still contains the substring and passes.
  let res = post_raw(
    &fx.router,
    "/api/client-errors",
    "application/json; charset=utf-8",
    &valid_report().to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}
