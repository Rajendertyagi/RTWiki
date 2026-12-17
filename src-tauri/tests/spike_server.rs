//! Phase 1 spike integration tests (plan Phase 1 tasks 6-8, ADR-060, §2.3).
//!
//! Headless, in-process proofs against the spike router and serve helpers:
//! router behaviour via `tower::ServiceExt::oneshot`, port-collision
//! reporting, and the in-process rebind mechanism (cancel → await → bind a
//! new listener on a new port → serve again). No GUI window is launched and
//! no production route is touched. Every await is bounded by `TIMEOUT`;
//! readiness uses a bounded poll, never an unbounded sleep.

use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use rtwiki_lib::spike::{bind_listener, build_router, serve_on, SpikeError};
use serde_json::Value;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// Upper bound for every network / task await in this file.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for collecting a response body.
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// Repo `build/web` directory (dev layout), mirroring `spike::resolve_web_dir`.
fn web_dir() -> PathBuf {
  PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("..")
    .join("build")
    .join("web")
}

fn get_request(uri: &str) -> Request<axum::body::Body> {
  Request::builder()
    .method(Method::GET)
    .uri(uri)
    .body(axum::body::Body::empty())
    .expect("build GET request")
}

/// Drive the router in-process and collect (status, headers, body text).
async fn get(router: Router, uri: &str) -> (StatusCode, HeaderMap, String) {
  let response = timeout(TIMEOUT, router.oneshot(get_request(uri)))
    .await
    .unwrap_or_else(|_| panic!("oneshot {uri} timed out"))
    .expect("oneshot must succeed");
  let status = response.status();
  let headers = response.headers().clone();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), MAX_BODY_BYTES),
  )
  .await
  .unwrap_or_else(|_| panic!("reading body of {uri} timed out"))
  .expect("response body must collect");
  (
    status,
    headers,
    String::from_utf8_lossy(&bytes).into_owned(),
  )
}

fn parse_json(body: &str, what: &str) -> Value {
  serde_json::from_str(body)
    .unwrap_or_else(|err| panic!("{what} must be JSON: {err}; body: {body}"))
}

#[tokio::test]
async fn health_returns_200_json() {
  let (status, headers, body) = get(build_router(None), "/health").await;
  assert_eq!(status, StatusCode::OK);
  let content_type = headers
    .get("content-type")
    .and_then(|value| value.to_str().ok())
    .unwrap_or("");
  assert!(
    content_type.contains("application/json"),
    "health content-type must be JSON, got {content_type:?}"
  );
  let json = parse_json(&body, "/health");
  assert_eq!(json.get("status").and_then(Value::as_str), Some("ok"));
  assert_eq!(
    json.get("service").and_then(Value::as_str),
    Some("rtwiki-spike")
  );
}

#[tokio::test]
async fn openapi_contains_ai_safe_spike_path() {
  let (status, _headers, body) = get(build_router(None), "/openapi.json").await;
  assert_eq!(status, StatusCode::OK);
  assert!(
    body.contains("/api/spike/ping"),
    "OpenAPI must contain the ai-safe spike path; body: {body}"
  );
  assert!(
    body.contains("ai-safe"),
    "OpenAPI must retain the ai-safe tag; body: {body}"
  );
  let json = parse_json(&body, "/openapi.json");
  let paths = json
    .get("paths")
    .and_then(Value::as_object)
    .expect("OpenAPI must have a paths object");
  assert!(paths.contains_key("/api/spike/ping"), "paths: {paths:?}");
}

#[tokio::test]
async fn ai_tools_includes_only_ai_safe_spike_route() {
  let (status, _headers, body) = get(build_router(None), "/api/ai/tools").await;
  assert_eq!(status, StatusCode::OK);
  let json = parse_json(&body, "/api/ai/tools");
  let tools = json
    .get("tools")
    .and_then(Value::as_array)
    .expect("tools manifest must have a tools array");
  // Phase 1 task 10 parity extension: ping + the three representative
  // ai-safe spike routes (GET page, POST page, POST attachment).
  assert_eq!(
    tools.len(),
    4,
    "exactly four ai-safe tools expected: {tools:?}"
  );
  assert_eq!(json.get("count").and_then(Value::as_u64), Some(4));
  assert_eq!(json.get("enabled").and_then(Value::as_bool), Some(true));
  let ping = tools
    .iter()
    .find(|t| t.get("path").and_then(Value::as_str) == Some("/api/spike/ping"))
    .expect("ping tool must be present");
  assert_eq!(ping.get("method").and_then(Value::as_str), Some("GET"));
  assert!(
    tools
      .iter()
      .all(|t| t.get("path").and_then(Value::as_str) != Some("/health")),
    "untagged /health must never appear in the AI manifest: {tools:?}"
  );
}

#[tokio::test]
async fn static_root_serves_index_html_and_rejects_traversal() {
  let dir = web_dir();
  let index = dir.join("index.html");
  if !index.exists() {
    eprintln!(
      "SKIP static_root_serves_index_html_and_rejects_traversal: {} does not exist \
       (run the frontend build first); traversal half skipped with it",
      index.display()
    );
    return;
  }

  let router = build_router(Some(dir));
  let (status, headers, body) = get(router.clone(), "/").await;
  assert_eq!(status, StatusCode::OK, "GET / must serve the SPA index");
  let content_type = headers
    .get("content-type")
    .and_then(|value| value.to_str().ok())
    .unwrap_or("");
  assert!(
    content_type.contains("text/html"),
    "GET / content-type must be text/html, got {content_type:?}"
  );
  assert!(!body.is_empty(), "GET / body must be the index document");

  // Traversal must be rejected / not served: never return Cargo.toml bytes.
  let (status, _headers, body) = get(router, "/../Cargo.toml").await;
  assert_ne!(
    status,
    StatusCode::OK,
    "traversal /../Cargo.toml must not be served (status {status})"
  );
  assert!(
    !body.contains("[package]"),
    "traversal response must not contain Cargo.toml content; body: {body}"
  );
}

#[tokio::test]
async fn unknown_path_returns_404() {
  let (status, _headers, _body) = get(build_router(None), "/definitely-not-a-spike-route").await;
  assert_eq!(status, StatusCode::NOT_FOUND);
}

/// One raw HTTP/1.1 GET over a real loopback socket. Returns the full
/// response text. Bounded by `TIMEOUT` at every step.
async fn http_get_once(addr: SocketAddr) -> Result<String, String> {
  http_get_path(addr, "/health").await
}

/// One raw HTTP/1.1 GET of `path` over a real loopback socket. Returns the
/// full response text. Bounded by `TIMEOUT` at every step.
async fn http_get_path(addr: SocketAddr, path: &str) -> Result<String, String> {
  let mut stream = timeout(TIMEOUT, tokio::net::TcpStream::connect(addr))
    .await
    .map_err(|_| format!("connect to {addr} timed out"))?
    .map_err(|err| format!("connect to {addr} failed: {err}"))?;
  let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
  timeout(TIMEOUT, stream.write_all(request.as_bytes()))
    .await
    .map_err(|_| "write timed out".to_string())?
    .map_err(|err| format!("write failed: {err}"))?;
  let mut buf = Vec::new();
  timeout(TIMEOUT, stream.read_to_end(&mut buf))
    .await
    .map_err(|_| "read timed out".to_string())?
    .map_err(|err| format!("read failed: {err}"))?;
  Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Bounded poll until the server answers `GET /health` with 200, or the
/// deadline passes. No unbounded sleep: each retry waits at most 10 ms and
/// the whole poll is capped by `TIMEOUT`.
async fn http_get_health_eventually(addr: SocketAddr) -> String {
  let deadline = tokio::time::Instant::now() + TIMEOUT;
  // Assigned on every non-returning poll iteration before it is read below.
  let mut last_err: String;
  loop {
    match http_get_once(addr).await {
      Ok(response) if response.contains("200") => return response,
      Ok(response) => last_err = format!("unexpected response: {response}"),
      Err(err) => last_err = err,
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "server at {addr} never answered /health within {TIMEOUT:?}: {last_err}"
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
}

#[tokio::test]
async fn port_collision_errors_and_bind_path_returns_err_not_panic() {
  let listener = TcpListener::bind("127.0.0.1:0")
    .await
    .expect("bind ephemeral listener");
  let addr = listener.local_addr().expect("listener local addr");

  // A second bind to the same loopback port must error (plan task 6:
  // "port collision is reported clearly").
  let second = TcpListener::bind(addr).await;
  assert!(
    second.is_err(),
    "second bind to occupied {addr} must error, got Ok"
  );

  // The spike's own bind path must surface the same failure as a typed
  // `SpikeError::Bind` (logged by `bind_listener`) — never a panic.
  let result = timeout(TIMEOUT, bind_listener(addr))
    .await
    .expect("bind_listener must not hang");
  assert!(
    matches!(result, Err(SpikeError::Bind(_))),
    "bind_listener on occupied {addr} must return Err(SpikeError::Bind), got {result:?}"
  );
}

#[tokio::test]
async fn in_process_rebind_serves_on_new_port_after_cancel() {
  // First serve task on an ephemeral port.
  let listener1 = TcpListener::bind("127.0.0.1:0")
    .await
    .expect("bind first listener");
  let addr1 = listener1.local_addr().expect("first addr");
  // Reserve a distinct second port while the first server is alive, so the
  // rebind target is provably a NEW port (not an OS-reused number).
  let probe = TcpListener::bind("127.0.0.1:0")
    .await
    .expect("bind probe listener");
  let addr2 = probe.local_addr().expect("second addr");
  assert_ne!(addr1.port(), addr2.port(), "rebind target must differ");
  drop(probe);

  let token1 = CancellationToken::new();
  let handle1 = tokio::spawn(serve_on(listener1, build_router(None), token1.clone()));
  let response1 = http_get_health_eventually(addr1).await;
  assert!(
    response1.contains("\"status\"") && response1.contains("ok"),
    "first server must answer /health; response: {response1}"
  );

  // Cancel and await the serve task (graceful shutdown, plan task 8).
  token1.cancel();
  let joined1 = timeout(TIMEOUT, handle1)
    .await
    .expect("first serve task must stop within timeout");
  joined1
    .expect("first serve task must not panic")
    .expect("first serve must exit cleanly");

  // Bind a NEW listener on the NEW port and serve again in-process (§2.3
  // listener-swap mechanism; the WebView reload wiring stays owner-verified).
  let listener2 = TcpListener::bind(addr2)
    .await
    .expect("bind second listener on new port");
  let token2 = CancellationToken::new();
  let handle2 = tokio::spawn(serve_on(listener2, build_router(None), token2.clone()));
  let response2 = http_get_health_eventually(addr2).await;
  assert!(
    response2.contains("\"status\"") && response2.contains("ok"),
    "second server must answer /health on the new port; response: {response2}"
  );

  token2.cancel();
  let joined2 = timeout(TIMEOUT, handle2)
    .await
    .expect("second serve task must stop within timeout");
  joined2
    .expect("second serve task must not panic")
    .expect("second serve must exit cleanly");
}

/// Phase 1 task 8 drain proof: cancelling the shutdown token while a slow
/// request is in flight must let that request complete with 200, and only
/// then end the serve task (both within bounded timeouts). The slow handler
/// sleeps `SPIKE_SLOW_DELAY_MS` (800 ms); the token is cancelled ~150 ms in,
/// well inside the handler's sleep, so the request is provably in flight.
#[tokio::test]
async fn graceful_shutdown_drains_in_flight_slow_request() {
  let listener = TcpListener::bind("127.0.0.1:0")
    .await
    .expect("bind ephemeral listener");
  let addr = listener.local_addr().expect("listener local addr");
  let token = CancellationToken::new();
  let handle = tokio::spawn(serve_on(listener, build_router(None), token.clone()));

  // Bounded readiness poll before the real request.
  let _ = http_get_health_eventually(addr).await;

  // Start the slow request in the background, then cancel mid-flight.
  let slow_addr = addr;
  let slow = tokio::spawn(async move { http_get_path(slow_addr, "/api/spike/slow").await });
  timeout(TIMEOUT, tokio::time::sleep(Duration::from_millis(150)))
    .await
    .expect("settle sleep must not hang");
  token.cancel();

  // The in-flight request must still complete with 200 (drained, not cut).
  let response = timeout(TIMEOUT, slow)
    .await
    .expect("slow request task must finish within timeout")
    .expect("slow request task must not panic")
    .expect("slow request must complete, not be cut by shutdown");
  assert!(
    response.contains("200"),
    "in-flight slow request must complete with 200 during drain; response: {response}"
  );
  assert!(
    response.contains("\"slow\""),
    "slow response body must arrive intact; response: {response}"
  );

  // Only after the drain does the serve task end — bounded.
  let joined = timeout(TIMEOUT, handle)
    .await
    .expect("serve task must end within timeout after drain");
  joined
    .expect("serve task must not panic")
    .expect("serve must exit cleanly");
}
