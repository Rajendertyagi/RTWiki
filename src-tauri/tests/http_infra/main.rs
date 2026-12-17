//! Phase 4 Round A HTTP infrastructure tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`) and a temp web dir. Assertions mirror the Bun suites
//! `tests/{request-host,cross-origin-guard,json-media-type-defence,
//! json-body-media-type,api-cache-control,security-headers,nonce,
//! foundation}.test.ts` where they exist. No listener is bound.

#[path = "../common/mod.rs"]
mod common;

mod errors;
mod headers;
mod health;
mod host_origin;
mod json_reader;
mod openapi;
mod static_assets;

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
    std::fs::write(
      web_dir.join("assets").join("app.js"),
      "console.log(\"app\")",
    )
    .expect("asset");
    std::fs::write(web_dir.join("themes").join("default.json"), DEFAULT_THEME).expect("theme");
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
  let router = build_router(state.clone()).expect("build router");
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
    axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024),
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

async fn get(router: &axum::Router, path: &str) -> Response {
  send(
    router,
    Method::GET,
    &format!("{ORIGIN}{path}"),
    &[("host", HOST)],
    "",
  )
  .await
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
