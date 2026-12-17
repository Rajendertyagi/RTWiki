//! Phase 4 Round A HTTP infrastructure tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`) and a temp web dir. Assertions mirror the Bun suites
//! `tests/{request-host,cross-origin-guard,json-media-type-defence,
//! json-body-media-type,api-cache-control,security-headers,nonce,
//! foundation}.test.ts` where they exist. No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::http::middleware::{is_allowed_host, should_fill_api_no_store};
use rtwiki_lib::http::{build_router, derive_ai_tools, read_json_with_limit};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";

const INDEX_HTML: &str = "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str = r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue","primaryShade":{"light":6,"dark":4}}"#;
// Same id/schema as DEFAULT_THEME with another primary, so a rewrite can
// be detected by content while the mtime proves the cache key.
const TEAL_THEME: &str = r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"teal","primaryShade":{"light":6,"dark":4}}"#;
const VIOLET_THEME: &str = r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"violet","primaryShade":{"light":6,"dark":4}}"#;

struct Fixture {
  _temp: common::TempDir,
  web_dir: PathBuf,
  worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
}

fn make_fixture(with_web: bool) -> Fixture {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  if with_web {
    std::fs::create_dir_all(web_dir.join("assets")).expect("assets dir");
    std::fs::create_dir_all(web_dir.join("themes")).expect("themes dir");
    std::fs::write(web_dir.join("index.html"), INDEX_HTML).expect("index");
    std::fs::write(web_dir.join("assets").join("app.js"), "console.log(\"app\")")
      .expect("asset");
    std::fs::write(
      web_dir.join("themes").join("default.json"),
      DEFAULT_THEME,
    )
    .expect("theme");
  }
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
    web_dir.clone(),
    worker.clone(),
    common::test_logger(),
  ));
  let router = build_router(state.clone());
  Fixture {
    _temp: temp,
    web_dir,
    worker,
    _state: state,
    router,
  }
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

struct Response {
  status: StatusCode,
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
  for (name, value) in headers {
    builder = builder.header(*name, *value);
  }
  let request = builder.body(Body::from(body.to_string())).expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(TIMEOUT, axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024))
    .await
    .expect("collect must not time out")
    .expect("collect body");
  Response {
    status,
    headers,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, &format!("{ORIGIN}{path}"), &[("host", HOST)], "").await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

fn header_str<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
  response.headers.get(name).and_then(|v| v.to_str().ok())
}

fn extract_meta_nonce(html: &str) -> Option<String> {
  let marker = "<meta name=\"rtwiki-preview-nonce\" content=\"";
  let start = html.find(marker)? + marker.len();
  let end = html[start..].find('"')? + start;
  Some(html[start..end].to_string())
}

/// The inline pre-paint theme `<style>` payload, for cache assertions.
fn extract_style(html: &str) -> Option<&str> {
  let start = html.find("<style>")? + "<style>".len();
  let end = html[start..].find("</style>")? + start;
  Some(&html[start..end])
}

/// Sets a file's mtime (used to prove the theme cache is mtime-keyed).
fn set_modified(path: &std::path::Path, time: std::time::SystemTime) {
  std::fs::OpenOptions::new()
    .write(true)
    .open(path)
    .expect("open for mtime")
    .set_modified(time)
    .expect("set mtime");
}

// ---------------------------------------------------------------------------
// Host allowlist
// ---------------------------------------------------------------------------

#[test]
fn host_allowlist_unit_matrix() {
  // Mirrors tests/request-host.test.ts.
  for host in [
    "127.0.0.1",
    "127.0.0.1:8080",
    "localhost",
    "LOCALHOST:8080",
    "[::1]:8080",
    "127.0.0.2",
    "127.1.2.3:9999",
    "::1",
    "[anything]",
  ] {
    assert!(is_allowed_host(Some(host), "127.0.0.1"), "{host} allowed");
  }
  for host in [
    "attacker.example",
    "attacker.example:8080",
    "localhost.evil.example:8080",
    "notlocalhost",
    "127.0.0.1.evil.example",
    "::1:8080",
    "::2",
  ] {
    assert!(!is_allowed_host(Some(host), "127.0.0.1"), "{host} refused");
  }
  assert!(is_allowed_host(None, "127.0.0.1"));
  assert!(is_allowed_host(Some(""), "127.0.0.1"));
  assert!(is_allowed_host(Some("[::1"), "127.0.0.1"));
  assert!(is_allowed_host(Some("192.168.1.50:8080"), "192.168.1.50"));
}

#[tokio::test]
async fn host_refusal_body_headers_and_cache() {
  let fx = make_fixture(true);
  // Rebinding shape on a GET (Host runs on every method).
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/api/ai/tools"),
    &[("host", "attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );
  // Registered before the guard: the refusal still carries no-store
  // (api-cache-control.test.ts) and the security headers.
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "x-frame-options"), Some("DENY"));
  assert_eq!(header_str(&res, "content-security-policy"), None);

  // Health with a foreign Host is refused too.
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/health"),
    &[("host", "attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);

  // Loopback spellings pass (port ignored).
  for host in ["127.0.0.1:9999", "localhost:8080", "[::1]:8080"] {
    let res = send(
      &fx.router,
      Method::GET,
      &format!("{ORIGIN}/health"),
      &[("host", host)],
      "",
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "host {host}");
  }
  // Missing Host header: fail open (no header set at all).
  let res = send(&fx.router, Method::GET, &format!("{ORIGIN}/health"), &[], "").await;
  assert_eq!(res.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Same-origin guard (probe: POST /api/ai/tools — passes the guard
// into the handler, which answers 404 for non-GET; a guard refusal
// is 403, so pass vs refuse is observable this round)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn origin_matrix() {
  let fx = make_fixture(true);
  let url = format!("{ORIGIN}/api/ai/tools");

  // Cross-origin POST refused.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("origin", "https://attacker.example")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );

  // Same-origin POST passes to the handler (404: POST is not GET here).
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("origin", ORIGIN)],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // No browser headers (CLI path) passes.
  let res = send(&fx.router, Method::POST, &url, &[("host", HOST)], "{}").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // GET cross-origin passes (guard is unsafe-methods only).
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/health"),
    &[("host", HOST), ("origin", "https://attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);

  // Sec-Fetch-Site: cross-site refuses even with a matching Origin;
  // same-origin passes.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[
      ("host", HOST),
      ("origin", ORIGIN),
      ("sec-fetch-site", "cross-site"),
    ],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("sec-fetch-site", "same-origin")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Referer fallback when Origin is absent.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("referer", "https://attacker.example/x")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("referer", &format!("{ORIGIN}/pages/1"))],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Opaque and malformed Origin refuse.
  for origin in ["null", "not a url"] {
    let res = send(
      &fx.router,
      Method::POST,
      &url,
      &[("host", HOST), ("origin", origin)],
      "{}",
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN, "origin {origin}");
  }

  // PUT/PATCH/DELETE are guarded too.
  for method in [Method::PUT, Method::PATCH, Method::DELETE] {
    let res = send(
      &fx.router,
      method.clone(),
      &url,
      &[("host", HOST), ("origin", "https://attacker.example")],
      "{}",
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN, "{method}");
  }
}

// ---------------------------------------------------------------------------
// JSON body reader (direct unit tests of the shared reader fn;
// no migrated POST route exists this round)
// ---------------------------------------------------------------------------

fn json_request(content_type: Option<&str>, body: &str, extra: &[(&str, &str)]) -> Request<Body> {
  let mut builder = Request::builder().method(Method::POST).uri("/echo");
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  for (name, value) in extra {
    builder = builder.header(*name, *value);
  }
  builder.body(Body::from(body.to_string())).expect("build request")
}

async fn reader_status(result: rtwiki_lib::http::middleware::JsonBodyResult) -> (StatusCode, String) {
  match result {
    Ok(_) => (StatusCode::OK, String::new()),
    Err(response) => {
      let status = response.status();
      let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .expect("collect refusal");
      (status, String::from_utf8_lossy(&bytes).into_owned())
    }
  }
}

#[tokio::test]
async fn json_reader_media_type_and_errors() {
  // Mirrors tests/json-body-media-type.test.ts.
  let (status, _) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), "{}", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("application/json;charset=utf-8"), "{}", &[]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, _) = reader_status(
    read_json_with_limit(json_request(Some("application/vnd.api+json"), "{}", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::OK);

  let (status, body) = reader_status(
    read_json_with_limit(json_request(Some("text/plain"), "{}", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Content-Type must be application/json"})
  );

  let (status, _) =
    reader_status(read_json_with_limit(json_request(None, "{}", &[]), 1024).await).await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

  // Media type reported before size.
  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("text/plain"), "x", &[("content-length", "99999")]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

  // Empty and malformed bodies.
  let (status, body) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), "", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Empty request body"})
  );

  let (status, body) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), "{not json", &[]), 1024).await,
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Invalid JSON"})
  );
}

#[tokio::test]
async fn json_reader_byte_ceiling() {
  // Streamed ceiling with a tiny test limit.
  let big = "{\"a\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}";
  let (status, body) = reader_status(
    read_json_with_limit(json_request(Some("application/json"), big, &[]), 16).await,
  )
  .await;
  assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
  assert_eq!(
    serde_json::from_str::<Value>(&body).unwrap(),
    json!({"error": "Request body too large"})
  );

  // Declared Content-Length over the ceiling refuses before reading.
  let (status, _) = reader_status(
    read_json_with_limit(
      json_request(Some("application/json"), "{}", &[("content-length", "99999")]),
      1024,
    )
    .await,
  )
  .await;
  assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

// ---------------------------------------------------------------------------
// Security headers + cache fill
// ---------------------------------------------------------------------------

#[tokio::test]
async fn security_headers_and_cache_control() {
  let fx = make_fixture(true);

  // Mirrors tests/security-headers.test.ts.
  let res = get(&fx.router, "/health").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "x-frame-options"), Some("DENY"));
  assert_eq!(header_str(&res, "referrer-policy"), Some("no-referrer"));
  assert_eq!(
    header_str(&res, "permissions-policy"),
    Some("geolocation=(), microphone=(), camera=()")
  );
  assert_eq!(header_str(&res, "content-security-policy"), None);
  // /health is outside /api/*: the gap-filler leaves it alone.
  assert_ne!(header_str(&res, "cache-control"), Some("no-store"));

  // API responses carry the filled no-store.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&res, "content-security-policy"), None);

  // Fill-if-absent predicate (handler-set policies are preserved;
  // no /api route sets one this round, so the predicate is asserted
  // directly alongside the static immutable preservation below).
  let mut headers = HeaderMap::new();
  assert!(should_fill_api_no_store("/api/pages", &headers));
  headers.insert(
    header::CACHE_CONTROL,
    axum::http::HeaderValue::from_static("private, no-cache"),
  );
  assert!(!should_fill_api_no_store("/api/attachments/x", &headers));
  assert!(!should_fill_api_no_store("/health", &HeaderMap::new()));
}

// ---------------------------------------------------------------------------
// /health
// ---------------------------------------------------------------------------

#[tokio::test]
async fn health_exact_shape() {
  let fx = make_fixture(true);
  let res = get(&fx.router, "/health").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body.get("status").and_then(Value::as_str), Some("ok"));
  assert_eq!(body.get("app").and_then(Value::as_str), Some("RTWiki"));
  assert_eq!(body.get("version").and_then(Value::as_str), Some("0.1.0"));
  assert_eq!(body["db"].get("ready").and_then(Value::as_bool), Some(true));
  let time = body.get("time").and_then(Value::as_str).expect("time string");
  assert!(
    chrono::DateTime::parse_from_rfc3339(time).is_ok(),
    "time must be ISO-8601: {time}"
  );
  // Key order as Bun's literal: status, app, version, db, time.
  let keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
  assert_eq!(keys, ["status", "app", "version", "db", "time"]);

  // Non-GET falls through to notFound, as Bun; HEAD answers like GET.
  let res = send(
    &fx.router,
    Method::POST,
    &format!("{ORIGIN}/health"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/health"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Static serving
// ---------------------------------------------------------------------------

#[tokio::test]
async fn static_index_nonce_bootstrap_and_freshness() {
  let fx = make_fixture(true);
  let first = get(&fx.router, "/").await;
  assert_eq!(first.status, StatusCode::OK);
  assert_eq!(
    header_str(&first, "content-type"),
    Some("text/html; charset=utf-8")
  );
  assert_eq!(header_str(&first, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&first, "content-security-policy"), None);
  let nonce1 = extract_meta_nonce(&first.body).expect("meta nonce present");
  assert!(!nonce1.is_empty());
  // The pre-paint bootstrap script carries the same request nonce.
  assert!(
    first.body.contains(&format!("nonce=\"{nonce1}\"")),
    "bootstrap script must carry the meta nonce: {}",
    first.body
  );
  assert!(first.body.contains("<style>"), "bootstrap style present");
  assert!(first.body.contains("<title>RTWiki</title>"), "document intact");

  let second = get(&fx.router, "/").await;
  let nonce2 = extract_meta_nonce(&second.body).expect("meta nonce present");
  assert_ne!(nonce1, nonce2, "nonces are fresh per request");
}

#[tokio::test]
async fn theme_bootstrap_cache_reuses_and_invalidates() {
  let fx = make_fixture(true);
  let theme_path = fx.web_dir.join("themes").join("default.json");
  let original_mtime = std::fs::metadata(&theme_path)
    .expect("theme metadata")
    .modified()
    .expect("theme mtime");

  // 1. First navigation builds and caches the bootstrap (light blue[6]).
  let first = get(&fx.router, "/").await;
  let first_style = extract_style(&first.body).expect("bootstrap style").to_string();
  assert!(
    first_style.contains("--mantine-primary-color-filled:#228be6"),
    "blue[6] expected: {first_style}"
  );

  // 2. Same cache key: the content changed but the mtime was restored, so
  //    the cached bootstrap is reused and the nonce still differs.
  std::fs::write(&theme_path, TEAL_THEME).expect("rewrite theme");
  set_modified(&theme_path, original_mtime);
  let second = get(&fx.router, "/").await;
  assert_eq!(
    extract_style(&second.body),
    Some(first_style.as_str()),
    "an unchanged (theme id, scheme, mtimes) key must reuse the bootstrap"
  );
  assert_ne!(
    extract_meta_nonce(&first.body),
    extract_meta_nonce(&second.body),
    "nonces stay per-request even on a cache hit"
  );

  // 3. An appearance PUT invalidates explicitly, so the teal definition
  //    now takes effect although the key components are unchanged.
  let res = send(
    &fx.router,
    Method::PUT,
    &format!("{ORIGIN}/api/settings/appearance"),
    &[
      ("host", HOST),
      ("origin", ORIGIN),
      ("content-type", "application/json"),
    ],
    r#"{"themeId":"default"}"#,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let third = get(&fx.router, "/").await;
  let third_style = extract_style(&third.body).expect("bootstrap style");
  assert_ne!(third_style, first_style.as_str(), "appearance PUT must invalidate");
  assert!(
    third_style.contains("--mantine-primary-color-filled:#12b886"),
    "teal[6] expected after invalidation: {third_style}"
  );

  // 4. A changed theme-file mtime invalidates on its own.
  std::fs::write(&theme_path, VIOLET_THEME).expect("rewrite theme");
  set_modified(
    &theme_path,
    original_mtime + std::time::Duration::from_secs(10),
  );
  let fourth = get(&fx.router, "/").await;
  let fourth_style = extract_style(&fourth.body).expect("bootstrap style");
  assert_ne!(fourth_style, third_style, "changed mtime must invalidate");
  assert!(
    fourth_style.contains("--mantine-primary-color-filled:#7950f2"),
    "violet[6] expected: {fourth_style}"
  );
}

#[tokio::test]
async fn static_head_has_headers_and_no_body() {
  let fx = make_fixture(true);
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::OK);
  assert_eq!(get_res.body, "console.log(\"app\")");

  let head_res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/assets/app.js"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(head_res.status, StatusCode::OK);
  assert_eq!(head_res.body, "", "HEAD must not return a body");
  assert_eq!(
    header_str(&head_res, "content-type"),
    header_str(&get_res, "content-type")
  );
  assert_eq!(
    header_str(&head_res, "cache-control"),
    header_str(&get_res, "cache-control")
  );
  assert_eq!(
    header_str(&head_res, "content-length"),
    header_str(&get_res, "content-length"),
    "HEAD carries the same Content-Length as GET without reading the file"
  );
  assert_eq!(header_str(&head_res, "content-length"), Some("18"));
}

/// Proves HEAD resolves headers from metadata only: while the asset is held
/// with an exclusive Windows handle (share mode `0`), `metadata` still
/// succeeds but `File::open` fails. HEAD must answer 200 with the usual
/// headers; GET must fail; after the lock is released GET serves again.
#[cfg(windows)]
#[tokio::test]
async fn static_head_does_not_open_the_file() {
  use std::os::windows::fs::OpenOptionsExt;

  let fx = make_fixture(true);
  let path = fx.web_dir.join("assets").join("app.js");
  let lock = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&path)
    .expect("exclusive handle on the asset");

  let head_res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/assets/app.js"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(head_res.status, StatusCode::OK, "{}", head_res.body);
  assert_eq!(head_res.body, "", "HEAD must not return a body");
  assert_eq!(
    header_str(&head_res, "content-type"),
    Some("text/javascript; charset=utf-8")
  );
  assert_eq!(
    header_str(&head_res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );
  assert_eq!(header_str(&head_res, "content-length"), Some("18"));

  // GET needs to open the file for streaming, which the lock denies.
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::INTERNAL_SERVER_ERROR);

  drop(lock);
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::OK);
  assert_eq!(get_res.body, "console.log(\"app\")");
}

#[tokio::test]
async fn static_assets_fallback_and_404() {
  let fx = make_fixture(true);

  let res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, "console.log(\"app\")");
  assert_eq!(
    header_str(&res, "content-type"),
    Some("text/javascript; charset=utf-8")
  );
  assert_eq!(
    header_str(&res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );
  assert!(!res.body.contains("rtwiki-preview-nonce"));

  // SPA fallback (extensionless) serves index with a nonce.
  let res = get(&fx.router, "/pages/deep/route").await;
  assert_eq!(res.status, StatusCode::OK);
  assert!(extract_meta_nonce(&res.body).is_some());

  // Missing asset with an extension: 404 JSON, no fallback.
  let res = get(&fx.router, "/assets/missing.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  // Unknown /api path: notFound body (never the SPA document).
  // (/api/pages itself is mounted since Round B; use a path no
  // feature router owns.)
  let res = get(&fx.router, "/api/definitely-not-a-route").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
}

#[tokio::test]
async fn static_wasm_and_fallback_content_types() {
  // Extensions outside Bun's CONTENT_TYPES map take
  // `Bun.file().type` (probed 2026-12-16): .wasm, .txt, .icc, .pfb.
  let fx = make_fixture(true);
  for (name, expected) in [
    ("app.wasm", "application/wasm"),
    ("notes.txt", "text/plain;charset=utf-8"),
    ("profile.icc", "application/vnd.iccprofile"),
    ("font.pfb", "application/x-font-type1"),
  ] {
    std::fs::write(fx.web_dir.join("assets").join(name), b"bytes").expect("asset");
    let res = get(&fx.router, &format!("/assets/{name}")).await;
    assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
    assert_eq!(header_str(&res, "content-type"), Some(expected), "{name}");
  }

  // NUL-containing paths are treated as missing (Bun's existsSync
  // is false; path.join does not throw): an extension still 404s,
  // an extensionless path still falls back to the SPA document.
  let res = get(&fx.router, "/%00.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = get(&fx.router, "/%00").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert!(extract_meta_nonce(&res.body).is_some());
}

#[tokio::test]
async fn static_traversal_malformed_and_missing_dist() {
  let fx = make_fixture(true);
  let res = get(&fx.router, "/%2e%2e/package.json").await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(json_body(&res), json!({"error": "Forbidden"}));

  let res = get(&fx.router, "/%ZZ").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Bad request"}));

  // Missing dist dir: no index to fall back to -> 404 JSON.
  let missing = make_fixture(false);
  let res = get(&missing.router, "/").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = get(&missing.router, "/assets/app.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn compiler_worker_csp() {
  let fx = make_fixture(true);
  std::fs::write(
    fx.web_dir.join("render-compiler-worker.js"),
    "console.log(\"worker\")",
  )
  .expect("worker file");
  let res = get(&fx.router, "/render-compiler-worker.js").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some("default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'")
  );
  assert_eq!(
    header_str(&res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );

  // Missing worker file: 404 still carries the narrow CSP (Bun's
  // setter middleware runs before static serving).
  let missing = make_fixture(true);
  let res = get(&missing.router, "/render-compiler-worker.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some("default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'")
  );
}

// ---------------------------------------------------------------------------
// OpenAPI + AI tools
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openapi_info_exact_and_byte_stable() {
  let fx = make_fixture(true);
  let first = get(&fx.router, "/openapi.json").await;
  assert_eq!(first.status, StatusCode::OK);
  assert_eq!(header_str(&first, "content-type"), Some("application/json"));
  let second = get(&fx.router, "/openapi.json").await;
  assert_eq!(first.body, second.body, "repeated reads byte-identical");

  let spec = json_body(&first);
  assert_eq!(spec.get("openapi").and_then(Value::as_str), Some("3.1.0"));
  let info = &spec["info"];
  assert_eq!(info.get("title").and_then(Value::as_str), Some("RTWiki API"));
  assert_eq!(info.get("version").and_then(Value::as_str), Some("0.1.0"));
  assert_eq!(
    info.get("description").and_then(Value::as_str),
    Some("RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent.")
  );
  let paths = spec["paths"].as_object().expect("paths");
  // The Phase 4-5 paths plus the Phase 7 import and attachment upload /
  // Markdown operations (twenty-six paths). Bun's document has no /health
  // path (unannotated routes are skipped by generateSpecs), so neither does
  // this one; the /health handler itself is unchanged (see health_exact_shape).
  assert_eq!(paths.len(), 26, "pages + import + schedule + attachments + settings paths: {paths:?}");
  assert!(!paths.contains_key("/health"), "/health must be absent: {paths:?}");
  assert!(paths.contains_key("/api/pages"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams/{index}"));
  assert!(paths.contains_key("/api/schedule/entries"));
  assert!(paths.contains_key("/api/settings/server"));
}

#[tokio::test]
async fn ai_tools_settings_envelope() {
  let fx = make_fixture(true);
  let all_true = json!({
    "pages": true, "attachments": true, "schedule": true,
    "settings": true, "import": true
  });

  // Unset: Bun defaults (disabled, every group on).
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    json_body(&res),
    json!({"tools": [], "enabled": false, "groups": all_true})
  );

  // Caller-supplied overrides must not ship (spike-only inputs):
  // ?enabled=true changes nothing while the DB says disabled.
  let res = get(&fx.router, "/api/ai/tools?enabled=true&group=pages").await;
  assert_eq!(json_body(&res)["enabled"], json!(false));

  // Explicitly disabled with a group off.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":false,"groups":{"pages":false,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(false));
  assert_eq!(body["tools"], json!([]));
  assert_eq!(body["groups"]["pages"], json!(false));

  // Enabled with a group off: groups echo the stored map; no pages
  // tools survive, while the migrated schedule/settings groups
  // (still on) keep theirs.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":false,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  let tools = body["tools"].as_array().expect("tools");
  assert_eq!(tools.len(), 14, "import + schedule + attachment + settings operations: {tools:?}");
  assert!(tools.iter().all(|tool| {
    let path = tool["path"].as_str().expect("tool path");
    path.starts_with("/api/schedule")
      || path.starts_with("/api/attachments")
      || path.starts_with("/api/settings")
      || path.starts_with("/api/import")
  }));
  assert_eq!(body["groups"]["pages"], json!(false));
  assert_eq!(body["groups"]["import"], json!(true));

  // Partial stored value: missing groups fall back to default true.
  seed_setting(&fx.worker, "ai.tools", r#"{"enabled":true,"groups":{"pages":false}}"#).await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["groups"]["pages"], json!(false));
  assert_eq!(body["groups"]["schedule"], json!(true));

  // Invalid stored value: whole defaults.
  seed_setting(&fx.worker, "ai.tools", "not json").await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(
    json_body(&res),
    json!({"tools": [], "enabled": false, "groups": all_true})
  );
}

#[test]
fn derive_ai_tools_synthetic_spec() {
  // Mirrors the spike parity test: derivation from an unseen spec,
  // Bun fallback name, summary→description→"" chain, parameters
  // ?? [], requestBody ?? null, untagged excluded, order preserved.
  let synthetic = json!({
    "paths": {
      "/api/zeta": {
        "post": {
          "tags": ["ai-safe"],
          "description": "Only a description",
          "requestBody": {"content": {"application/json": {"schema": {"type": "object"}}}}
        }
      },
      "/api/pages/{id}": {
        "get": {
          "tags": ["ai-safe"],
          "summary": "Synthetic page read",
          "parameters": [
            {"in": "path", "name": "id", "required": true, "schema": {"type": "string"}}
          ]
        },
        "delete": { "summary": "Untagged synthetic delete" }
      },
      "/health": { "get": { "summary": "Health" } }
    }
  });
  let tools = derive_ai_tools(&synthetic);
  assert_eq!(tools.len(), 2, "only ai-safe operations: {tools:?}");
  // Insertion order preserved (Bun does not sort).
  assert_eq!(tools[0].get("path").and_then(Value::as_str), Some("/api/zeta"));
  assert_eq!(tools[0].get("name").and_then(Value::as_str), Some("post_api_zeta"));
  assert_eq!(
    tools[0].get("description").and_then(Value::as_str),
    Some("Only a description")
  );
  assert_eq!(tools[0].get("parameters"), Some(&json!([])));
  assert!(tools[0].get("requestBody").is_some_and(|v| !v.is_null()));
  assert_eq!(
    tools[1].get("name").and_then(Value::as_str),
    Some("get_api_pages_id_")
  );
  assert_eq!(
    tools[1].get("description").and_then(Value::as_str),
    Some("Synthetic page read")
  );
  assert!(tools[1].get("requestBody").is_some_and(Value::is_null));
}

#[tokio::test]
async fn core_error_mapping_never_leaks() {
  use axum::response::IntoResponse;
  let response = rtwiki_lib::core::error::CoreError::WorkerShutdown.into_response();
  assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
  let bytes = axum::body::to_bytes(response.into_body(), 4096)
    .await
    .expect("collect");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).unwrap(),
    json!({"error": "Internal server error"})
  );
}


