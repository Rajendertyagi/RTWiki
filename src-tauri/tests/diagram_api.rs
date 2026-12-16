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

mod common;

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
  let router = build_router(state.clone());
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

#[tokio::test]
async fn list_and_read_rich_diagrams() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(header_str(&res, "content-type"), Some("application/json"));
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  // Exact Bun wire shape: blockId omitted (not null) when absent.
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [
        {
          "index": 0,
          "blockId": "d1",
          "language": "plantuml",
          "source": "@startuml\nA --> B",
          "truncated": false
        },
        {
          "index": 1,
          "language": "mermaid",
          "source": "graph TD\n  X --> Y",
          "truncated": false
        }
      ],
      "total": 2
    })
  );

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/1")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"diagram": {
      "index": 1,
      "language": "mermaid",
      "source": "graph TD\n  X --> Y",
      "truncated": false
    }})
  );
}

#[tokio::test]
async fn list_diagram_page_blocks() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({
      "title": "Diagram Page",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [
          {"id": "a", "source": "first"},
          {"id": "b", "source": "second", "language": "graphviz"}
        ]
      }).to_string()
    }),
  )
  .await;
  let page_id = page["id"].as_str().expect("id");

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [
        {"index": 0, "blockId": "a", "language": "mermaid", "source": "first", "truncated": false},
        {"index": 1, "blockId": "b", "language": "graphviz", "source": "second", "truncated": false}
      ],
      "total": 2
    })
  );

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["diagram"]["source"], json!("first"));
}

#[tokio::test]
async fn empty_and_non_diagram_pages() {
  let fx = make_fixture();

  // Rich page with no diagram blocks: empty list, 404 for index 0.
  let prose = create_ok(
    &fx.router,
    json!({
      "title": "Prose",
      "content": rich(json!([
        {"type": "paragraph", "content": [{"type": "text", "text": "prose", "styles": {}}]}
      ]))
    }),
  )
  .await;
  let prose_id = prose["id"].as_str().expect("id");
  let res = get(&fx.router, &format!("/api/pages/{prose_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let res = get(&fx.router, &format!("/api/pages/{prose_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Diagram not found"}));

  // Non-diagram page type: same empty answers.
  let markdown = create_ok(
    &fx.router,
    json!({
      "title": "Md",
      "pageType": "markdown",
      "content": json!({"version": 1, "markdown": "# heading\n\n```mermaid\ngraph TD\n```"}).to_string()
    }),
  )
  .await;
  let markdown_id = markdown["id"].as_str().expect("id");
  let res = get(&fx.router, &format!("/api/pages/{markdown_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let res = get(&fx.router, &format!("/api/pages/{markdown_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);

  // Empty rich content ('') reads as no diagrams.
  let empty = create_ok(&fx.router, json!({"title": "Empty", "content": "[]"})).await;
  let empty_id = empty["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &empty_id, "").await;
  let res = get(&fx.router, &format!("/api/pages/{empty_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
}

#[tokio::test]
async fn malformed_stored_content_answers_422() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  // Not JSON at all.
  set_content(&fx.worker, &page_id, "not json").await;
  for path in [
    format!("/api/pages/{page_id}/diagrams"),
    format!("/api/pages/{page_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": "Stored rich content is not valid JSON."}),
      "{path}"
    );
  }
  let version = get_page_ok(&fx.router, &page_id).await["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Stored rich content is not valid JSON."})
  );

  // Valid JSON, wrong shape.
  set_content(&fx.worker, &page_id, "{\"not\":\"an array\"}").await;
  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Stored rich content is not a block array."})
  );

  // Malformed diagram-page content.
  let diagram_page = create_ok(
    &fx.router,
    json!({
      "title": "Broken Diagram",
      "pageType": "diagram",
      "content": json!({"version": 1, "type": "diagram", "source": "graph TD\n A --> B"}).to_string()
    }),
  )
  .await;
  let diagram_id = diagram_page["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &diagram_id, "garbage").await;
  for path in [
    format!("/api/pages/{diagram_id}/diagrams"),
    format!("/api/pages/{diagram_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {}", res.body);
    assert!(json_body(&res)["error"].is_string(), "{path}");
  }
  let version = get_page_ok(&fx.router, &diagram_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&diagram_id, "0"),
    &json!({"version": version, "source": "graph LR\n X --> Y"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
}

#[tokio::test]
async fn missing_and_trashed_page_answer_404_before_index() {
  let fx = make_fixture();
  let missing = "00000000-0000-4000-8000-000000000000";

  for path in [
    format!("/api/pages/{missing}/diagrams"),
    format!("/api/pages/{missing}/diagrams/0"),
    // Page-not-found wins over a malformed index (pages.ts:468-474).
    format!("/api/pages/{missing}/diagrams/abc"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Page not found"}), "{path}");
  }
  // Same precedence on edit, with a valid body.
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(missing, "abc"),
    &json!({"version": 1, "source": "graph TD\n A --> B"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));

  // Trashed pages are not found either (living-page read).
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let res = delete(&fx.router, &format!("/api/pages/{page_id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  for path in [
    format!("/api/pages/{page_id}/diagrams"),
    format!("/api/pages/{page_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Page not found"}), "{path}");
  }
}

#[tokio::test]
async fn index_parsing_and_out_of_range() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");

  // Non-decimal forms refuse on read and edit alike (400).
  for bad in ["-1", "1.5", "abc", "0x10", "1e1", "%20%20"] {
    let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/{bad}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "GET {bad}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": INDEX_MESSAGE}), "GET {bad}");
    let res = patch_json(
      &fx.router,
      &patch_diagram_path(&page_id, bad),
      &json!({"version": version, "source": "graph TD\n A --> B"}),
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "PATCH {bad}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": INDEX_MESSAGE}), "PATCH {bad}");
  }

  // Valid integers past the end are 404, including digit strings
  // beyond the safe-integer range (still a valid address format).
  for index in ["2", "99", "99999999999999999999999999"] {
    let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/{index}")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "GET {index}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Diagram not found"}), "GET {index}");
    let res = patch_json(
      &fx.router,
      &patch_diagram_path(&page_id, index),
      &json!({"version": version, "source": "x"}),
    )
    .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "PATCH {index}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": "Diagram not found"}), "PATCH {index}");
  }
}

// ---------------------------------------------------------------------------
// Targeted edit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn patch_rich_diagram_preserves_form_and_props() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let before = get_page_ok(&fx.router, &page_id).await;
  let version = before["version"].as_i64().expect("version");

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "1"),
    &json!({"version": version, "source": "graph LR\n  P --> Q", "language": "graphviz"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["page"].clone();
  assert_eq!(updated["version"], json!(version + 1));

  let blocks: Value = serde_json::from_str(updated["content"].as_str().expect("content"))
    .expect("content parses");
  // Untouched bare-string block keeps its form and props.
  assert_eq!(blocks[0]["content"], json!("@startuml\nA --> B"));
  assert_eq!(
    blocks[0]["props"],
    json!({"language": "plantuml", "backgroundColor": "red"})
  );
  // Edited PlainContent[] block is now one text node with the new language.
  assert_eq!(
    blocks[1]["children"][0]["content"],
    json!([{"type": "text", "text": "graph LR\n  P --> Q", "styles": {}}])
  );
  assert_eq!(blocks[1]["children"][0]["props"], json!({"language": "graphviz"}));

  // The pre-edit snapshot is the newest revision (shared update path).
  let res = get(&fx.router, &format!("/api/pages/{page_id}/revisions")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let revisions_body = json_body(&res);
  let revisions = revisions_body["revisions"].as_array().expect("revisions");
  assert_eq!(revisions[0]["content"], before["content"]);

  // Omitting language leaves the stored language unchanged.
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version + 1, "source": "@startuml\nC --> D"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let blocks: Value =
    serde_json::from_str(json_body(&res)["page"]["content"].as_str().expect("content"))
      .expect("content parses");
  assert_eq!(
    blocks[0]["props"],
    json!({"language": "plantuml", "backgroundColor": "red"})
  );
  assert_eq!(blocks[0]["content"], json!("@startuml\nC --> D"));
}

#[tokio::test]
async fn patch_diagram_page_v2_and_v1_rewrite() {
  let fx = make_fixture();

  let v2 = create_ok(
    &fx.router,
    json!({
      "title": "V2",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [
          {"id": "a", "source": "first"},
          {"id": "b", "source": "second", "language": "graphviz"}
        ]
      }).to_string()
    }),
  )
  .await;
  let v2_id = v2["id"].as_str().expect("id").to_string();
  let v2_version = v2["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&v2_id, "1"),
    &json!({"version": v2_version, "source": "second updated", "language": "plantuml"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let content: Value =
    serde_json::from_str(json_body(&res)["page"]["content"].as_str().expect("content"))
      .expect("content parses");
  assert_eq!(
    content,
    json!({
      "version": 2,
      "type": "diagram",
      "blocks": [
        {"id": "a", "source": "first"},
        {"id": "b", "source": "second updated", "language": "plantuml"}
      ]
    })
  );

  // A v1 page serialises back as v2 with the synthetic 'main' id.
  let v1 = create_ok(
    &fx.router,
    json!({
      "title": "V1",
      "pageType": "diagram",
      "content": json!({"version": 1, "type": "diagram", "source": "graph TD\n A --> B"}).to_string()
    }),
  )
  .await;
  let v1_id = v1["id"].as_str().expect("id").to_string();
  let v1_version = v1["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&v1_id, "0"),
    &json!({"version": v1_version, "source": "graph LR\n X --> Y"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let content: Value =
    serde_json::from_str(json_body(&res)["page"]["content"].as_str().expect("content"))
      .expect("content parses");
  assert_eq!(
    content,
    json!({
      "version": 2,
      "type": "diagram",
      "blocks": [{"id": "main", "source": "graph LR\n X --> Y"}]
    })
  );
}

#[tokio::test]
async fn patch_stale_version_answers_409_and_changes_nothing() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let before = get_page_ok(&fx.router, &page_id).await;
  let version = before["version"].as_i64().expect("version");

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let after_first = get_page_ok(&fx.router, &page_id).await;

  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "stale write"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": CONFLICT_MESSAGE}));

  // Nothing was written by the stale attempt.
  let after_stale = get_page_ok(&fx.router, &page_id).await;
  assert_eq!(after_stale["content"], after_first["content"]);
  assert_eq!(after_stale["version"], after_first["version"]);
}

#[tokio::test]
async fn patch_body_validation_messages() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");
  let path = patch_diagram_path(&page_id, "0");

  let cases: Vec<(Value, &str)> = vec![
    (json!({"source": "x"}), VERSION_REQUIRED),
    (json!({"version": 0, "source": "x"}), VERSION_REQUIRED),
    (json!({"version": 1.5, "source": "x"}), VERSION_REQUIRED),
    (json!({"version": "1", "source": "x"}), VERSION_REQUIRED),
    (json!({"version": null, "source": "x"}), VERSION_REQUIRED),
    (
      json!({"version": version}),
      "Invalid input: expected string, received undefined",
    ),
    (
      json!({"version": version, "source": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"version": version, "source": null}),
      "Invalid input: expected string, received null",
    ),
    (
      json!({"version": version, "source": "x".repeat(100_001)}),
      "Too big: expected string to have <=100000 characters",
    ),
    (
      json!({"version": version, "source": "x", "language": "bogus"}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    (
      json!({"version": version, "source": "x", "language": null}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    (
      json!({"version": version, "source": "x", "language": 5}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    // Declaration order: version beats source beats language.
    (json!({"source": 5, "language": "bogus"}), VERSION_REQUIRED),
    (
      json!({"version": version, "source": 5, "language": "bogus"}),
      "Invalid input: expected string, received number",
    ),
  ];
  for (body, message) in cases {
    let res = patch_json(&fx.router, &path, &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  // Non-object bodies take the object message.
  for (raw, message) in [
    ("null", "Invalid input: expected object, received null"),
    ("[]", "Invalid input: expected object, received array"),
    ("\"hi\"", "Invalid input: expected object, received string"),
  ] {
    let res = send(
      &fx.router,
      Method::PATCH,
      &url(&path),
      Some("application/json"),
      raw,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(json_body(&res), json!({"error": message}), "{raw}");
  }

  // Unknown keys are stripped, never rejected.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": version, "source": "stripped ok", "bogusKey": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}

#[tokio::test]
async fn patch_precedence_body_guard_and_validator_before_handler() {
  let fx = make_fixture();
  let missing = "00000000-0000-4000-8000-000000000000";

  // Invalid body + missing page: the validator runs before the
  // handler in Bun, so the body error wins (400, not 404).
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(missing, "0"),
    &json!({"source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": VERSION_REQUIRED}));

  // Wrong media type + missing page: the guard wins over everything.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&patch_diagram_path(missing, "0")),
    Some("text/plain"),
    "{\"version\":1,\"source\":\"x\"}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json"})
  );

  // Malformed JSON + missing page: 400 Invalid JSON from the guard.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&patch_diagram_path(missing, "0")),
    Some("application/json"),
    "{not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));

  // Invalid body + bad index + existing page: body error wins.
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "abc"),
    &json!({"source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": VERSION_REQUIRED}));
}

#[tokio::test]
async fn patch_not_found_cases() {
  let fx = make_fixture();

  // Non-diagram page type: surgery answers not_found.
  let markdown = create_ok(
    &fx.router,
    json!({
      "title": "Md",
      "pageType": "markdown",
      "content": json!({"version": 1, "markdown": "# heading"}).to_string()
    }),
  )
  .await;
  let markdown_id = markdown["id"].as_str().expect("id").to_string();
  let markdown_version = markdown["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&markdown_id, "0"),
    &json!({"version": markdown_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Diagram not found"}));

  // Empty rich content: not_found, not malformed.
  let empty = create_ok(&fx.router, json!({"title": "Empty", "content": "[]"})).await;
  let empty_id = empty["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &empty_id, "").await;
  let empty_version = get_page_ok(&fx.router, &empty_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&empty_id, "0"),
    &json!({"version": empty_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Diagram not found"}));

  // Trashed page: page-not-found (the living read fails first).
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let trashed_version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");
  let res = delete(&fx.router, &format!("/api/pages/{page_id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": trashed_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
}

#[tokio::test]
async fn count_and_depth_caps_on_read_and_edit() {
  let fx = make_fixture();

  // 51 diagram blocks: the list exposes 50; index 49 edits, 50 is 404.
  let blocks: Vec<Value> = (0..51)
    .map(|i| json!({"type": "diagram", "content": format!("source {i}")}))
    .collect();
  let page = create_ok(
    &fx.router,
    json!({"title": "Many", "content": rich(json!(blocks))}),
  )
  .await;
  let page_id = page["id"].as_str().expect("id").to_string();
  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["total"], json!(50));
  assert_eq!(body["diagrams"].as_array().expect("diagrams").len(), 50);
  assert_eq!(
    body["diagrams"][49],
    json!({"index": 49, "language": "mermaid", "source": "source 49", "truncated": false})
  );

  let version = page["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "49"),
    &json!({"version": version, "source": "source 49 updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated_version = json_body(&res)["page"]["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "50"),
    &json!({"version": updated_version, "source": "source 50 updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Diagram not found"}));

  // Depth 64 is reachable and editable.
  let at_cap = create_ok(
    &fx.router,
    json!({"title": "At Cap", "content": rich(json!([nested_diagram(64, "at-cap source")]))}),
  )
  .await;
  let at_cap_id = at_cap["id"].as_str().expect("id").to_string();
  let res = get(&fx.router, &format!("/api/pages/{at_cap_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [{"index": 0, "language": "mermaid", "source": "at-cap source", "truncated": false}],
      "total": 1
    })
  );
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&at_cap_id, "0"),
    &json!({"version": at_cap["version"], "source": "at-cap updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  // Depth 65 stored directly: read omits it; edit answers 422
  // (the update path validates the whole document first).
  let beyond = create_ok(&fx.router, json!({"title": "Beyond", "content": "[]"})).await;
  let beyond_id = beyond["id"].as_str().expect("id").to_string();
  let beyond_content = rich(json!([nested_diagram(65, "beyond-cap source")]));
  set_content(&fx.worker, &beyond_id, &beyond_content).await;
  let res = get(&fx.router, &format!("/api/pages/{beyond_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let beyond_version = get_page_ok(&fx.router, &beyond_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&beyond_id, "0"),
    &json!({"version": beyond_version, "source": "edited"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    get_page_ok(&fx.router, &beyond_id).await["content"],
    json!(beyond_content)
  );
}

#[tokio::test]
async fn oversized_stored_source_reads_truncated() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Big", "content": "[]"})).await;
  let page_id = page["id"].as_str().expect("id").to_string();
  let big_source = "x".repeat(100_001);
  set_content(
    &fx.worker,
    &page_id,
    &rich(json!([{"type": "diagram", "content": big_source}])),
  )
  .await;

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let diagram = json_body(&res)["diagram"].clone();
  assert_eq!(diagram["truncated"], json!(true));
  assert_eq!(diagram["source"].as_str().expect("source").chars().count(), 100_000);
}

// ---------------------------------------------------------------------------
// Title length: Zod v4 code points, route and service in agreement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn title_length_counts_code_points_end_to_end() {
  let fx = make_fixture();
  let astral_200 = "\u{1F600}".repeat(200);
  let astral_201 = "\u{1F600}".repeat(201);

  // 200 astral characters (400 UTF-16 units) pass create + read.
  let page = create_ok(&fx.router, json!({"title": astral_200})).await;
  assert_eq!(page["title"], json!(astral_200));
  let page_id = page["id"].as_str().expect("id").to_string();
  let version = page["version"].as_i64().expect("version");

  // 201 astral characters refuse with Bun's Zod message.
  let res = post_json(&fx.router, "/api/pages", &json!({"title": astral_201})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );

  // BMP boundary unchanged.
  let res = post_json(&fx.router, "/api/pages", &json!({"title": "x".repeat(201)})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );
  create_ok(&fx.router, json!({"title": "x".repeat(200)})).await;

  // The service agrees on update too: 200 astral passes, 201 refuses.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&format!("/api/pages/{page_id}")),
    Some("application/json"),
    &json!({"title": astral_200, "version": version}).to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let version = json_body(&res)["page"]["version"].as_i64().expect("version");
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&format!("/api/pages/{page_id}")),
    Some("application/json"),
    &json!({"title": astral_201, "version": version}).to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );
}

// ---------------------------------------------------------------------------
// Manifest parity incl. diagrams; attachments route deferred (Phase 5)
// ---------------------------------------------------------------------------

const PAGES_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_pages_ai_tools.json");

#[tokio::test]
async fn manifest_includes_diagram_tools_and_excludes_attachments() {
  let fx = make_fixture();
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  // The manifest also carries the Phase 5 schedule/settings tools;
  // this test compares the pages group.
  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/pages"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(PAGES_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools: Vec<Value> = fixture["tools"]
    .as_array()
    .expect("fixture tools")
    .iter()
    .cloned()
    .collect();
  assert_eq!(bun_tools.len(), 17, "capture pages tools incl. page-attachments (Phase 5 Round B)");

  // Path order is asserted order-sensitively (derivation follows
  // spec path order, and both the fixture and ApiDoc follow the
  // Phase 0 capture order — diagrams before convert); operation
  // order within a path is not (utoipa emits get/delete/patch for
  // {id} where the capture is get/patch/delete), so tool equality
  // itself stays set-based via by_name below.
  let rust_paths: Vec<&str> = rust_tools
    .iter()
    .map(|tool| tool["path"].as_str().expect("tool path"))
    .collect();
  let bun_paths: Vec<&str> = bun_tools
    .iter()
    .map(|tool| tool["path"].as_str().expect("tool path"))
    .collect();
  assert_eq!(rust_paths, bun_paths, "manifest path order must match Bun capture");
  let by_name = |tools: &[Value]| -> std::collections::BTreeMap<String, Value> {
    tools
      .iter()
      .map(|tool| (tool["name"].as_str().expect("tool name").to_string(), tool.clone()))
      .collect()
  };
  assert_eq!(by_name(&rust_tools), by_name(&bun_tools));

  // The three diagram tools are present with their capture names.
  for name in [
    "getApiPagesByIdDiagrams",
    "getApiPagesByIdDiagramsByIndex",
    "patchApiPagesByIdDiagramsByIndex",
  ] {
    assert!(by_name(&rust_tools).contains_key(name), "{name} must be in the manifest");
  }
  assert!(by_name(&rust_tools).contains_key("getApiPagesByIdAttachments"));
}

#[tokio::test]
async fn attachments_route_mounted_since_phase_5() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  // Mounted since Phase 5 Round B: the diagram page references no
  // attachments, so the metadata list is empty (Bun's answer).
  let res = get(&fx.router, &format!("/api/pages/{page_id}/attachments")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"attachments": [], "total": 0}));

  // And present in the generated document.
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let spec = json_body(&res);
  assert!(
    spec["paths"].as_object().expect("paths").contains_key("/api/pages/{id}/attachments"),
    "attachments path must be in the spec since Phase 5 Round B"
  );
}
