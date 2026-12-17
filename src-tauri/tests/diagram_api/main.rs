//! Phase 4 Round C diagram-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Mirrors the Bun HTTP suite
//! `tests/diagram-extraction.test.ts` at the route layer: list/read/
//! targeted-edit flows, Bun's exact error precedence (body guard +
//! validator before the handler; page-not-found before index parse;
//! malformed 422 before out-of-range 404; CAS 409 last), Zod
//! first-issue messages probed against the installed Zod build, the
//! code-point title cap end-to-end, and manifest parity including
//! the diagram tools. The page-attachments read stays deferred to
//! Phase 5 and is asserted absent. No listener is bound.
//!
//! Helpers follow the `pages_api.rs` pattern (each integration file
//! carries its own small fixture; `tests/common` holds only the
//! temp-dir/logger helpers shared since Phase 2).

#[path = "../common/mod.rs"]
mod common;

mod caps;
mod index;
mod manifest;
mod patch;
mod patch_errors;
mod read;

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
const VERSION_REQUIRED: &str = "A page version is required: reload the page and try again";
const CONFLICT_MESSAGE: &str = "This page was changed in another tab or window, so your changes were not saved. Copy your text, then reload the page and add it again.";
const INDEX_MESSAGE: &str = "Diagram index must be a non-negative integer";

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

/// Creates a page through the HTTP API and returns its DTO.
async fn create_ok(router: &axum::Router, body: Value) -> Value {
  let res = post_json(router, "/api/pages", &body).await;
  assert_eq!(res.status, StatusCode::CREATED, "create: {}", res.body);
  json_body(&res)["page"].clone()
}

async fn get_page_ok(router: &axum::Router, id: &str) -> Value {
  let res = get(router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK, "get page: {}", res.body);
  json_body(&res)["page"].clone()
}

/// Rewrites stored content directly, as the Bun suite does with
/// `db.run('UPDATE pages SET content = ? …')` for malformed/empty
/// fixtures the create path would reject.
async fn set_content(worker: &DbWorker, id: &str, content: &str) {
  let id = id.to_string();
  let content = content.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET content = ?1 WHERE id = ?2",
        rusqlite::params![content, id],
      )?;
      Ok(())
    })
    .await
    .expect("set content");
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

fn rich(blocks: Value) -> String {
  blocks.to_string()
}

/// The Bun suite's two-diagram rich page: a bare-string block with
/// id/props, and a nested PlainContent[] block without either.
fn rich_diagram_blocks() -> Value {
  json!([
    {
      "type": "diagram",
      "id": "d1",
      "props": {"language": "plantuml", "backgroundColor": "red"},
      "content": "@startuml\nA --> B"
    },
    {
      "type": "bulletListItem",
      "content": [],
      "children": [
        {
          "type": "diagram",
          "content": [
            {"type": "text", "text": "graph TD\n  X", "styles": {}},
            {"type": "text", "text": " --> Y", "styles": {}}
          ]
        }
      ]
    }
  ])
}

async fn rich_page_with_diagrams(router: &axum::Router) -> String {
  let page = create_ok(
    router,
    json!({"title": "Diagrams", "content": rich(rich_diagram_blocks())}),
  )
  .await;
  page["id"].as_str().expect("id").to_string()
}

/// A diagram block nested so the block itself sits at `depth`
/// (top level = 1), mirroring the Bun suite's helper.
fn nested_diagram(depth: usize, source: &str) -> Value {
  let mut block = json!({"type": "diagram", "content": source});
  for _ in 1..depth {
    block = json!({"type": "paragraph", "content": [], "children": [block]});
  }
  block
}

fn patch_diagram_path(id: &str, index: &str) -> String {
  format!("/api/pages/{id}/diagrams/{index}")
}

// ---------------------------------------------------------------------------
// List / read
// ---------------------------------------------------------------------------
