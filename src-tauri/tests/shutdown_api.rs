//! Phase 5 Round C shutdown-route tests: oneshot against
//! `build_router` with a temp DB. Mirrors the Bun suites
//! `tests/shutdown.test.ts` (route half) and `tests/app.test.ts`
//! (shutdown cases): token issuance shape and uniqueness, the
//! same-origin gate on issuance, wrong/missing-token refusals,
//! correct-token 202 + signal fired (the Phase 9 lifecycle hook —
//! the test process never exits), the 405s, and per-instance token
//! isolation. No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides, SHUTDOWN_TOKEN_HEADER};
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
const TOKEN: &str = "test-shutdown-token-abc123";

struct Fixture {
  _temp: common::TempDir,
  _worker: Arc<DbWorker>,
  state: Arc<AppState>,
  router: axum::Router,
}

fn make_fixture() -> Fixture {
  make_fixture_with_token(TOKEN)
}

fn make_fixture_with_token(token: &str) -> Fixture {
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
  let state = Arc::new(
    AppState::new(config, web_dir, worker.clone(), common::test_logger())
      .with_shutdown_token(token),
  );
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    _worker: worker,
    state,
    router,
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

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

fn is_uuid_shape(value: &str) -> bool {
  value.len() == 36
    && value
      .bytes()
      .enumerate()
      .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) && b == b'-' || b.is_ascii_hexdigit())
}

// ---------------------------------------------------------------------------
// Token issuance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn token_issuance_shape_and_cli_path() {
  let fx = make_fixture();
  // Matching Origin → 200 with the configured token.
  let res = send(
    &fx.router,
    Method::GET,
    &url("/api/shutdown/token"),
    &[(header::ORIGIN.as_str(), ORIGIN)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"token": TOKEN}));

  // No browser headers (CLI path) → also 200; issuance needs no token.
  let res = send(
    &fx.router,
    Method::GET,
    &url("/api/shutdown/token"),
    &[],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"token": TOKEN}));
}

#[tokio::test]
async fn generated_tokens_are_uuids_and_unique_per_instance() {
  // Production generation (no override): UUID shape, distinct per state.
  let make_state = || {
    let temp = common::TempDir::new();
    let web_dir = temp.join("web");
    std::fs::create_dir_all(&web_dir).expect("web dir");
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
    let state = Arc::new(AppState::new(
      config,
      web_dir,
      worker,
      common::test_logger(),
    ));
    (temp, state)
  };
  let (_t1, state_a) = make_state();
  let (_t2, state_b) = make_state();
  assert!(
    is_uuid_shape(&state_a.shutdown_token),
    "{}",
    state_a.shutdown_token
  );
  assert!(
    is_uuid_shape(&state_b.shutdown_token),
    "{}",
    state_b.shutdown_token
  );
  assert_ne!(state_a.shutdown_token, state_b.shutdown_token);

  // Each instance issues and accepts only its own token.
  let router_a = build_router(state_a.clone()).expect("build router");
  let router_b = build_router(state_b.clone()).expect("build router");
  for (router, state) in [(&router_a, &state_a), (&router_b, &state_b)] {
    let res = send(router, Method::GET, &url("/api/shutdown/token"), &[], "").await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(json_body(&res)["token"], json!(state.shutdown_token));
  }
  let res = send(
    &router_a,
    Method::POST,
    &url("/api/shutdown"),
    &[(SHUTDOWN_TOKEN_HEADER, state_b.shutdown_token.as_str())],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert!(!state_a.shutdown_signal.is_cancelled());
}

#[tokio::test]
async fn token_issuance_cross_origin_refused() {
  let fx = make_fixture();
  // GET is outside the app-wide unsafe-method guard, so the
  // handler's own same-origin check answers Bun's route body
  // (403 {"error":"Forbidden"}, no code) — shutdown.test.ts cases.
  for headers in [
    vec![(header::ORIGIN.as_str(), "http://evil.com")],
    vec![(header::ORIGIN.as_str(), "null")],
    vec![(header::ORIGIN.as_str(), "not-a-url")],
    vec![("sec-fetch-site", "cross-site")],
    vec![("sec-fetch-site", "same-site")],
    vec![("sec-fetch-site", "none")],
    vec![(header::ORIGIN.as_str(), "http://localhost")],
  ] {
    let res = send(
      &fx.router,
      Method::GET,
      &url("/api/shutdown/token"),
      &headers,
      "",
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::FORBIDDEN,
      "{headers:?}: {}",
      res.body
    );
    assert_eq!(json_body(&res), json!({"error": "Forbidden"}));
  }
}

// ---------------------------------------------------------------------------
// Shutdown POST
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_wrong_or_missing_token_refused() {
  let fx = make_fixture();
  // No token header.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown"),
    &[(header::ORIGIN.as_str(), ORIGIN)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Invalid shutdown token"}));
  assert!(!fx.state.shutdown_signal.is_cancelled());

  // Wrong token: same refusal, and the real token never appears.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown"),
    &[
      (header::ORIGIN.as_str(), ORIGIN),
      (SHUTDOWN_TOKEN_HEADER, "wrong-token"),
    ],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(json_body(&res), json!({"error": "Invalid shutdown token"}));
  assert!(!res.body.contains(TOKEN), "token leaked: {}", res.body);
  assert!(!fx.state.shutdown_signal.is_cancelled());
}

#[tokio::test]
async fn shutdown_correct_token_fires_signal_and_answers_202() {
  let fx = make_fixture();
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown"),
    &[
      (header::ORIGIN.as_str(), ORIGIN),
      (SHUTDOWN_TOKEN_HEADER, TOKEN),
    ],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::ACCEPTED, "{}", res.body);
  assert_eq!(res.body, "{\"status\":\"shutting_down\"}");
  assert!(
    fx.state.shutdown_signal.is_cancelled(),
    "the Phase 9 lifecycle signal must have fired"
  );

  // Idempotent, as Bun's coordinator is: a second POST also answers 202.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown"),
    &[
      (header::ORIGIN.as_str(), ORIGIN),
      (SHUTDOWN_TOKEN_HEADER, TOKEN),
    ],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::ACCEPTED, "{}", res.body);
}

#[tokio::test]
async fn shutdown_cross_origin_post_refused_before_token() {
  let fx = make_fixture();
  // Even with the correct token, a cross-origin POST is refused by
  // the app-wide origin guard (production shape, with code) and the
  // signal never fires.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown"),
    &[
      (header::ORIGIN.as_str(), "https://evil.example"),
      (SHUTDOWN_TOKEN_HEADER, TOKEN),
    ],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
  assert_eq!(json_body(&res)["code"], json!("forbidden"));
  assert!(!fx.state.shutdown_signal.is_cancelled());
}

#[tokio::test]
async fn shutdown_method_refusals() {
  let fx = make_fixture();
  for method in [Method::GET, Method::PUT, Method::DELETE, Method::PATCH] {
    let res = send(&fx.router, method.clone(), &url("/api/shutdown"), &[], "").await;
    assert_eq!(
      res.status,
      StatusCode::METHOD_NOT_ALLOWED,
      "{method}: {}",
      res.body
    );
    assert_eq!(json_body(&res), json!({"error": "Method not allowed"}));
  }
  assert!(!fx.state.shutdown_signal.is_cancelled());

  // POST on /token has no Bun route: falls through to notFound.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/shutdown/token"),
    &[(SHUTDOWN_TOKEN_HEADER, TOKEN)],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  assert!(!fx.state.shutdown_signal.is_cancelled());
}
