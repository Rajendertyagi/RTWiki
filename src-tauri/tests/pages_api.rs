//! Phase 4 Round B page-route tests: oneshot against `build_router`
//! with a temp DB (full migration chain via the real `DbWorker`).
//! Mirrors the Bun HTTP suites `tests/{pages,pages-pagination,
//! pages-batch,pages-batch-delete,pages-batch-move,pages-batch-restore,
//! page-conversion,page-hierarchy,recovery-page-restore}.test.ts`
//! at the route layer: statuses, success bodies and Bun's exact
//! error shapes (Zod first-issue messages probed against the
//! installed Zod build). OpenAPI/manifest parity compares against
//! the committed Phase 0 capture slices in `tests/fixtures/`
//! (provenance recorded in each fixture). No listener is bound.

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
const PAGINATION_MESSAGE: &str =
  "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer";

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

fn rich_doc(text: &str) -> String {
  json!([{"type": "paragraph", "content": [{"type": "text", "text": text, "styles": {}}]}])
    .to_string()
}

/// Creates a page through the HTTP API and returns its DTO.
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

// ---------------------------------------------------------------------------
// Create → get → list (search, pagination window, template/snippet)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_get_list_search_and_filters() {
  let fx = make_fixture();
  let quantum = create_ok(
    &fx.router,
    json!({"title": "Quantum Physics Notes", "content": rich_doc("quarks")}),
  )
  .await;
  assert_eq!(quantum["pageType"], json!("rich"));
  assert_eq!(quantum["version"], json!(1));
  assert_eq!(quantum["parentId"], Value::Null);
  assert_eq!(quantum["deletedAt"], Value::Null);
  assert_eq!(quantum["icon"], Value::Null);
  assert_eq!(quantum["isTemplate"], json!(false));
  // Single-page DTOs carry no backlinkCount (Bun contract).
  assert!(quantum.get("backlinkCount").is_none(), "{quantum}");
  let quantum_id = quantum["id"].as_str().expect("id").to_string();

  create_ok(
    &fx.router,
    json!({"title": "History Timeline", "content": rich_doc("dates")}),
  )
  .await;
  create_ok(
    &fx.router,
    json!({"title": "My Template", "isTemplate": true}),
  )
  .await;
  create_ok(
    &fx.router,
    json!({"title": "My Snippet", "isSnippet": true}),
  )
  .await;

  // Get by id round-trips the created DTO.
  let res = get(&fx.router, &format!("/api/pages/{quantum_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["page"], quantum);
  assert_eq!(header_str(&res, "content-type"), Some("application/json"));
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));

  // Search by title substring and by content text.
  let res = get(&fx.router, "/api/pages?q=Physics").await;
  let body = json_body(&res);
  let titles: Vec<&str> = body["pages"]
    .as_array()
    .expect("pages")
    .iter()
    .map(|p| p["title"].as_str().unwrap())
    .collect();
  assert_eq!(titles, ["Quantum Physics Notes"]);
  // List DTOs carry backlinkCount (service merge).
  assert_eq!(body["pages"][0]["backlinkCount"], json!(0));

  let res = get(&fx.router, "/api/pages?q=quarks").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["id"], json!(quantum_id));

  // Empty q is no search at all (Bun `|| undefined`).
  let res = get(&fx.router, "/api/pages?q=").await;
  assert_eq!(json_body(&res)["total"], json!(4));

  // Pagination window: limit/offset slice the same ordering.
  let res = get(&fx.router, "/api/pages?limit=2&offset=0").await;
  let first_window = json_body(&res);
  assert_eq!(first_window["pages"].as_array().unwrap().len(), 2);
  assert_eq!(first_window["total"], json!(4));
  let res = get(
    &fx.router,
    &format!("/api/pages?limit=2&offset=2"),
  )
  .await;
  let second_window = json_body(&res);
  assert_eq!(second_window["pages"].as_array().unwrap().len(), 2);
  let first_ids: Vec<&str> = first_window["pages"]
    .as_array()
    .unwrap()
    .iter()
    .map(|p| p["id"].as_str().unwrap())
    .collect();
  let second_ids: Vec<&str> = second_window["pages"]
    .as_array()
    .unwrap()
    .iter()
    .map(|p| p["id"].as_str().unwrap())
    .collect();
  assert!(first_ids.iter().all(|id| !second_ids.contains(id)));

  // Template/snippet filters.
  let res = get(&fx.router, "/api/pages?template=true").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["title"], json!("My Template"));
  let res = get(&fx.router, "/api/pages?snippet=true").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["title"], json!("My Snippet"));
}

#[tokio::test]
async fn list_query_validation() {
  let fx = make_fixture();
  create_ok(&fx.router, json!({"title": "Only Page"})).await;

  // Overlong search term (201 chars) refuses, never clamps.
  let long_q = "x".repeat(201);
  let res = get(&fx.router, &format!("/api/pages?q={long_q}")).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Search text is limited to 200 characters. Shorten your search."})
  );

  for query in [
    "limit=0",
    "limit=101",
    "limit=abc",
    "limit=1.5",
    "limit=",
    "offset=-1",
    "offset=abc",
    "offset=0.5",
  ] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(json_body(&res), json!({"error": PAGINATION_MESSAGE}), "{query}");
  }

  for query in ["template=yes", "template=false", "template=", "snippet=1"] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Invalid filter: template and snippet accept only 'true'"}),
      "{query}"
    );
  }

  // Boundary values pass.
  for query in ["limit=1", "limit=100", "offset=0", "limit=100&offset=9999"] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::OK, "{query}: {}", res.body);
  }
}

// ---------------------------------------------------------------------------
// Create validation (Zod first-issue messages)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_validation_messages() {
  let fx = make_fixture();
  let cases: Vec<(Value, &str)> = vec![
    (json!({}), "Invalid input: expected string, received undefined"),
    (
      json!({"title": ""}),
      "Too small: expected string to have >=1 characters",
    ),
    (
      json!({"title": "x".repeat(201)}),
      "Too big: expected string to have <=200 characters",
    ),
    (
      json!({"title": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"title": "t", "pageType": "bogus"}),
      "Invalid option: expected one of \"rich\"|\"html\"|\"diagram\"|\"markdown\"|\"code\"|\"file\"|\"render\"",
    ),
    (
      json!({"title": "t", "content": 5}),
      "Invalid input: expected string, received number",
    ),
    (json!({"title": "t", "parentId": "nope"}), "Invalid UUID"),
    (
      json!({"title": "t", "parentId": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"title": "t", "icon": "bogus"}),
      "Invalid option: expected one of \"note\"|\"book\"|\"star\"|\"heart\"|\"idea\"|\"question\"|\"warning\"|\"check\"|\"code\"|\"file\"|\"folder\"|\"calendar\"|\"link\"|\"photo\"|\"music\"|\"rocket\"",
    ),
    (
      json!({"title": "t", "color": "bogus"}),
      "Invalid option: expected one of \"gray\"|\"red\"|\"pink\"|\"grape\"|\"violet\"|\"blue\"|\"cyan\"|\"teal\"|\"green\"|\"lime\"|\"yellow\"|\"orange\"",
    ),
    (
      json!({"title": "t", "templateId": null}),
      "Invalid input: expected string, received null",
    ),
    (
      json!({"title": "t", "isTemplate": "yes"}),
      "Invalid input: expected boolean, received string",
    ),
    // Declaration order: title beats pageType; pageType beats parentId.
    (
      json!({"title": "", "pageType": "bogus"}),
      "Too small: expected string to have >=1 characters",
    ),
    (
      json!({"title": "t", "pageType": "bogus", "parentId": "nope"}),
      "Invalid option: expected one of \"rich\"|\"html\"|\"diagram\"|\"markdown\"|\"code\"|\"file\"|\"render\"",
    ),
  ];
  for (body, message) in cases {
    let res = post_json(&fx.router, "/api/pages", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}: {}", res.body);
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  // Non-object bodies.
  for (raw, message) in [
    ("null", "Invalid input: expected object, received null"),
    ("[]", "Invalid input: expected object, received array"),
    ("\"hi\"", "Invalid input: expected object, received string"),
    ("5", "Invalid input: expected object, received number"),
  ] {
    let res = send(
      &fx.router,
      Method::POST,
      &url("/api/pages"),
      Some("application/json"),
      raw,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(json_body(&res), json!({"error": message}), "{raw}");
  }

  // Unknown keys are stripped (Zod default), never rejected.
  let page = create_ok(
    &fx.router,
    json!({"title": "Stripped", "bogusKey": 1, "another": {"x": 2}}),
  )
  .await;
  assert_eq!(page["title"], json!("Stripped"));

  // Unknown parent is a hierarchy 404 from the service transaction.
  let res = post_json(
    &fx.router,
    "/api/pages",
    &json!({"title": "Orphan", "parentId": "00000000-0000-4000-8000-000000000000"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Parent page not found"}));
}

// ---------------------------------------------------------------------------
// Update: CAS, version requirement, presence rejections, identity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn update_cas_and_validation() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({"title": "Original", "icon": "star", "color": "red"}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();
  let path = format!("/api/pages/{id}");

  // Happy path: title update bumps the version; omitted icon untouched.
  let res = patch_json(&fx.router, &path, &json!({"title": "Updated", "version": 1})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["page"].clone();
  assert_eq!(updated["title"], json!("Updated"));
  assert_eq!(updated["version"], json!(2));
  assert_eq!(updated["icon"], json!("star"));
  assert_eq!(updated["color"], json!("red"));

  // Stale version: 409 with Bun's exact conflict text.
  let res = patch_json(&fx.router, &path, &json!({"title": "Stale", "version": 1})).await;
  assert_eq!(res.status, StatusCode::CONFLICT);
  assert_eq!(json_body(&res), json!({"error": CONFLICT_MESSAGE}));

  // Missing/invalid version: the schema's custom message, always 400.
  for body in [
    json!({"title": "x"}),
    json!({"version": "2"}),
    json!({"version": 0}),
    json!({"version": -1}),
    json!({"version": 1.5}),
    json!({"version": null}),
  ] {
    let res = patch_json(&fx.router, &path, &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": VERSION_REQUIRED}), "{body}");
  }

  // Presence rejections run before schema parsing.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": 2, "pageType": "html"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page type conversion is not supported"})
  );
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": 2, "parentId": null}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Use POST /api/pages/:id/move to change page hierarchy"})
  );

  // Icon null clears; a following omitted icon leaves the clear alone.
  let res = patch_json(&fx.router, &path, &json!({"version": 2, "icon": null})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["icon"], Value::Null);
  let res = patch_json(&fx.router, &path, &json!({"version": 3, "title": "Again"})).await;
  assert_eq!(json_body(&res)["page"]["icon"], Value::Null);

  // Unknown keys stripped; bad enum still refused.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": 4, "bogus": 1, "title": "Fine"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = patch_json(&fx.router, &path, &json!({"version": 5, "icon": "bogus"})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res)["error"].as_str().unwrap().starts_with("Invalid option: expected one of"),
    true
  );

  // Missing page: 404 Page not found (after validation passes).
  let res = patch_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000",
    &json!({"version": 1, "title": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
}

// ---------------------------------------------------------------------------
// Duplicate, single delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn duplicate_and_single_delete() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({"title": "Original Page", "content": rich_doc("content here")}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();

  let res = post_json(&fx.router, &format!("/api/pages/{id}/duplicate"), &json!({})).await;
  // Duplicate takes no body; an empty JSON object is not required —
  // Bun's handler never reads one. (Sent here as {} for uniformity;
  // the no-body form is exercised below via DELETE-free path.)
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let copy = json_body(&res)["page"].clone();
  assert_ne!(copy["id"], page["id"]);
  assert_eq!(copy["title"], json!("Original Page - Copy"));
  assert_eq!(copy["content"], page["content"]);

  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/duplicate",
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));

  // Soft delete: 200 {ok:true}; the page then 404s everywhere living.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
}

// ---------------------------------------------------------------------------
// Moves: single + batch, cycle and unknown refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn move_single_and_batch() {
  let fx = make_fixture();
  let parent = create_ok(&fx.router, json!({"title": "Parent"})).await;
  let child = create_ok(&fx.router, json!({"title": "Child"})).await;
  let parent_id = parent["id"].as_str().unwrap().to_string();
  let child_id = child["id"].as_str().unwrap().to_string();

  // Single move under the parent.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": parent_id, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let moved = json_body(&res);
  assert_eq!(moved["page"]["parentId"], json!(parent_id));
  assert_eq!(moved["originParentId"], Value::Null);
  assert_eq!(moved["destinationParentId"], json!(parent_id));
  assert!(
    moved["destinationSiblings"]
      .as_array()
      .unwrap()
      .iter()
      .any(|s| s["id"] == json!(child_id)),
    "{moved}"
  );
  assert!(
    moved["originSiblings"]
      .as_array()
      .unwrap()
      .iter()
      .all(|s| s["id"] != json!(child_id)),
    "{moved}"
  );

  // Cycle: moving the parent under its own child refuses 400.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{parent_id}/move"),
    &json!({"newParentId": child_id, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Cannot move a page into itself or its descendants"})
  );

  // Unknown page / unknown parent: hierarchy 404s.
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/move",
    &json!({"newParentId": null, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": "00000000-0000-4000-8000-000000000000", "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Parent page not found"}));

  // Move validation messages.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected string, received undefined"})
  );
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": null, "newPosition": -1}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected number to be >=0"})
  );

  // Batch move: two roots under the parent in one transaction.
  let a = create_ok(&fx.router, json!({"title": "Batch A"})).await;
  let b = create_ok(&fx.router, json!({"title": "Batch B"})).await;
  let a_id = a["id"].as_str().unwrap().to_string();
  let b_id = b["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [
      {"id": a_id, "newParentId": parent_id, "newPosition": 1},
      {"id": b_id, "newParentId": parent_id, "newPosition": 2},
    ]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"movedIds": [a_id, b_id], "total": 2})
  );

  // Batch move with an unknown id rolls the whole batch back.
  let c = create_ok(&fx.router, json!({"title": "Batch C"})).await;
  let c_id = c["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [
      {"id": c_id, "newParentId": parent_id, "newPosition": 3},
      {"id": "00000000-0000-4000-8000-000000000000", "newParentId": null, "newPosition": 0},
    ]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
  let res = get(&fx.router, &format!("/api/pages/{c_id}")).await;
  assert_eq!(json_body(&res)["page"]["parentId"], Value::Null);
}

#[tokio::test]
async fn max_uuid_parent_is_not_a_validation_error() {
  // The max UUID is accepted by Zod's `.uuid()` (probed against the
  // installed Zod 4.6.7 build; lowercase literal only), so as a
  // parentId it reaches the service and answers Bun's 404
  // "Parent page not found" — never 400 "Invalid UUID". As a batch
  // id it is simply unknown: empty-batch 200s, as Bun answers.
  const MAX_UUID: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";
  let fx = make_fixture();

  let res = post_json(
    &fx.router,
    "/api/pages",
    &json!({"title": "Orphan Max", "parentId": MAX_UUID}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Parent page not found"}));

  let page = create_ok(&fx.router, json!({"title": "Movable"})).await;
  let id = page["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/move"),
    &json!({"newParentId": MAX_UUID, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Parent page not found"}));

  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [{"id": id, "newParentId": MAX_UUID, "newPosition": 0}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Parent page not found"}));

  // Unknown-id batches stay empty 200s (not 400).
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": [MAX_UUID]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"trashedIds": [], "total": 0}));
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [MAX_UUID]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"restoredIds": [], "total": 0}));
}

// ---------------------------------------------------------------------------
// Batch create
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_create_atomic() {
  let fx = make_fixture();
  let res = post_json(
    &fx.router,
    "/api/pages/batch",
    &json!({"pages": [{"title": "One"}, {"title": "Two", "pageType": "markdown"}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let pages = json_body(&res)["pages"].as_array().unwrap().clone();
  assert_eq!(pages.len(), 2);
  assert_eq!(pages[1]["pageType"], json!("markdown"));

  // One bad item refuses the whole batch; nothing is created.
  let res = post_json(
    &fx.router,
    "/api/pages/batch",
    &json!({"pages": [{"title": "Good"}, {"title": ""}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected string to have >=1 characters"})
  );
  let res = get(&fx.router, "/api/pages").await;
  assert_eq!(json_body(&res)["total"], json!(2));

  // Array-level refusals precede item checks.
  let res = post_json(&fx.router, "/api/pages/batch", &json!({"pages": []})).await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected array to have >=1 items"})
  );
  let res = post_json(&fx.router, "/api/pages/batch", &json!({})).await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected array, received undefined"})
  );
}

// ---------------------------------------------------------------------------
// Batch trash (deepest-first), trash list, batch + single restore
// ---------------------------------------------------------------------------

async fn make_chain(router: &axum::Router) -> (String, String, String) {
  let parent = create_ok(router, json!({"title": "Chain Parent"})).await;
  let parent_id = parent["id"].as_str().unwrap().to_string();
  let child = create_ok(
    router,
    json!({"title": "Chain Child", "parentId": parent_id}),
  )
  .await;
  let child_id = child["id"].as_str().unwrap().to_string();
  let grandchild = create_ok(
    router,
    json!({"title": "Chain Grandchild", "parentId": child_id}),
  )
  .await;
  let grandchild_id = grandchild["id"].as_str().unwrap().to_string();
  (parent_id, child_id, grandchild_id)
}

#[tokio::test]
async fn batch_trash_deepest_first_and_restore() {
  let fx = make_fixture();
  let (parent_id, child_id, grandchild_id) = make_chain(&fx.router).await;

  // Input order parent/grandchild/child; response is deepest-first.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": [parent_id, grandchild_id, child_id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"trashedIds": [grandchild_id, child_id, parent_id], "total": 3})
  );

  // Trash list shows all three with deletedAt set.
  let res = get(&fx.router, "/api/pages/trash").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(3));
  assert!(body["pages"]
    .as_array()
    .unwrap()
    .iter()
    .all(|p| p["deletedAt"].is_string()));

  // All-unknown batch is a 200 with an empty list, not a 400.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": ["00000000-0000-4000-8000-000000000000"]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"trashedIds": [], "total": 0}));

  // Batch restore is shallowest-first regardless of input order.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [grandchild_id, child_id, parent_id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"restoredIds": [parent_id, child_id, grandchild_id], "total": 3})
  );
  let res = get(&fx.router, &format!("/api/pages/{grandchild_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["page"]["parentId"], json!(child_id));

  // Batch validation: bad UUID refuses before anything moves.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": ["nope"]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid UUID"}));
}

#[tokio::test]
async fn single_restore_and_permanent_delete() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Restore Me"})).await;
  let id = page["id"].as_str().unwrap().to_string();

  // Restoring a living page is "not found in trash".
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found in trash"}));

  // Trash it, then restore it back to living.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["id"], json!(id));
  assert_eq!(json_body(&res)["page"]["deletedAt"], Value::Null);

  // Permanent delete needs the explicit confirmation parameter.
  let res = delete(&fx.router, &format!("/api/pages/{id}/permanent")).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Permanent deletion requires confirmation", "code": "confirmation_required"})
  );

  // A living page cannot be permanently deleted even with confirm.
  let res = delete(&fx.router, &format!("/api/pages/{id}/permanent?confirm=permanent")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found in trash"}));

  // Trashed + confirm: gone for good, revisions included.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = delete(&fx.router, &format!("/api/pages/{id}/permanent?confirm=permanent")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
}

#[tokio::test]
async fn single_trash_restore_corrupt_snapshot_is_generic_500() {
  // The single trash-restore route is Bun's one exception: it does
  // not map `RecoveryDataExpiredError`, so a corrupt pre-delete
  // snapshot answers the catch-all generic 500
  // (`pages.ts:827-829`), while batch-restore maps the same error
  // to 410 `recovery_data_expired`. Corrupt the snapshot's
  // children JSON (still non-NULL and recent, so the latest-snapshot
  // lookup selects it and strict validation then fails).
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Corrupt Restore"})).await;
  let id = page["id"].as_str().unwrap().to_string();
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let corrupt_id = id.clone();
  fx.worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE page_revisions SET children_snapshot = 'not json' \
         WHERE page_id = ?1 AND capture_kind = 'before_soft_delete'",
        rusqlite::params![corrupt_id],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt snapshot");

  // Single restore: generic 500, no leaked detail, page stays trashed.
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Internal server error"}));

  // Batch restore of the same page: the mapped 410 shape.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::GONE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"})
  );
}

// ---------------------------------------------------------------------------
// Revisions: list, undo, expired snapshot
// ---------------------------------------------------------------------------

#[tokio::test]
async fn revisions_list_undo_and_expiry() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "V1 Title"})).await;
  let id = page["id"].as_str().unwrap().to_string();

  // No revisions yet.
  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"revisions": []}));

  // An update captures a before_update revision.
  let res = patch_json(
    &fx.router,
    &format!("/api/pages/{id}"),
    &json!({"title": "V2 Title", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  let revisions = json_body(&res)["revisions"].as_array().unwrap().clone();
  assert_eq!(revisions.len(), 1);
  assert_eq!(revisions[0]["captureKind"], json!("before_update"));
  assert_eq!(revisions[0]["title"], json!("V1 Title"));
  assert_eq!(revisions[0]["pageId"], json!(id));
  let rev_id = revisions[0]["id"].as_str().unwrap().to_string();

  // Undo to the snapshot reverts the title.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/revisions/{rev_id}/restore"),
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["title"], json!("V1 Title"));

  // A bogus revision id on a living page is the 410 expired shape.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/revisions/00000000-0000-4000-8000-000000000000/restore"),
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::GONE);
  assert_eq!(
    json_body(&res),
    json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"})
  );

  // Missing page: revisions list 404s; restore answers not-in-trash.
  let res = get(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/revisions",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/revisions/00000000-0000-4000-8000-000000000000/restore",
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found in trash"}));
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conversion_pairs_and_refusals() {
  let fx = make_fixture();
  let code_content = json!({"version": 1, "language": "markdown", "source": "# Heading\n\nBody."})
    .to_string();
  let page = create_ok(
    &fx.router,
    json!({"title": "Code Page", "pageType": "code", "content": code_content}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();

  // Allowed, lossless pair: code(markdown) → markdown, no warning key.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert_eq!(
    body["conversion"],
    json!({"from": "code", "to": "markdown", "lossy": false})
  );
  assert!(body.get("warning").is_none(), "{body}");

  // Disallowed pair refuses 400 with the service message.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "html", "expectedVersion": 2}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Conversion from markdown to html is not available."})
  );

  // Stale expectedVersion conflicts before pair checks matter.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "code", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CONFLICT);
  assert_eq!(json_body(&res), json!({"error": CONFLICT_MESSAGE}));

  // Lossy pair carries the warning.
  let js_content =
    json!({"version": 1, "language": "javascript", "source": "const x = 1;"}).to_string();
  let js_page = create_ok(
    &fx.router,
    json!({"title": "JS Page", "pageType": "code", "content": js_content}),
  )
  .await;
  let js_id = js_page["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["conversion"]["lossy"], json!(true));
  assert_eq!(
    body["warning"],
    json!("This conversion keeps the original as a revision you can restore. Some formatting or file data is not carried into the new type.")
  );

  // Validation and missing-page shapes.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "bogus", "expectedVersion": 2}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res)["error"].as_str().unwrap().starts_with("Invalid option: expected one of"),
    true
  );
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "markdown"}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected number, received undefined"})
  );
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/convert",
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));
}

// ---------------------------------------------------------------------------
// Backlinks / outgoing links, recovery operations, body reader
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backlinks_links_and_recovery_operations() {
  let fx = make_fixture();
  let target = create_ok(&fx.router, json!({"title": "Target Page"})).await;
  let target_id = target["id"].as_str().unwrap().to_string();
  let link_content = json!([{
    "type": "paragraph",
    "content": [
      {"type": "text", "text": "See ", "styles": {}},
      {"type": "link", "href": format!("#/page/{target_id}"), "content": [{"type": "text", "text": "the target", "styles": {}}]}
    ]
  }])
  .to_string();
  let linker = create_ok(
    &fx.router,
    json!({"title": "Linker Page", "content": link_content}),
  )
  .await;
  let linker_id = linker["id"].as_str().unwrap().to_string();

  let res = get(&fx.router, &format!("/api/pages/{target_id}/backlinks")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let backlinks = json_body(&res)["backlinks"].as_array().unwrap().clone();
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0]["id"], json!(linker_id));
  assert_eq!(backlinks[0]["title"], json!("Linker Page"));
  assert!(backlinks[0]["snippet"].is_string(), "{backlinks:?}");

  let res = get(&fx.router, &format!("/api/pages/{linker_id}/links")).await;
  let links = json_body(&res)["links"].as_array().unwrap().clone();
  assert_eq!(links.len(), 1);
  assert_eq!(links[0]["id"], json!(target_id));
  assert_eq!(links[0]["snippet"], Value::Null);

  // Unknown ids answer empty lists, never 404 (Bun parity).
  let res = get(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/backlinks",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"backlinks": []}));

  // Recovery operations view reflects the writes above.
  let res = patch_json(
    &fx.router,
    &format!("/api/pages/{linker_id}"),
    &json!({"title": "Linker Renamed", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = delete(&fx.router, &format!("/api/pages/{linker_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = get(&fx.router, "/api/recovery/operations").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let operations = json_body(&res)["operations"].as_array().unwrap().clone();
  let kinds: Vec<&str> = operations
    .iter()
    .map(|op| op["operationKind"].as_str().unwrap())
    .collect();
  assert!(kinds.contains(&"page.update"), "{kinds:?}");
  assert!(kinds.contains(&"page.trash"), "{kinds:?}");
  let first = &operations[0];
  for key in [
    "id",
    "operationKind",
    "targetPageId",
    "targetAttachmentId",
    "beforeRevisionId",
    "afterRevisionId",
    "actor",
    "status",
    "createdAt",
  ] {
    assert!(first.get(key).is_some(), "operation key {key}: {first}");
  }
}

#[tokio::test]
async fn unknown_subpaths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  // Unmatched subpath under a mounted prefix: Bun's app.notFound
  // answers the JSON body, never an empty framework 404.
  let res = get(&fx.router, "/api/pages/nope/deep/path").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  let res = get(&fx.router, "/api/recovery/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  // Wrong method on a known path: Bun falls through to notFound
  // (404 JSON), not a framework 405.
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/pages"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}

#[tokio::test]
async fn body_reader_refusals_at_the_route() {
  let fx = make_fixture();
  // Wrong media type: 415 before any parsing.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("text/plain"),
    "{\"title\":\"x\"}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json"})
  );

  // Malformed JSON: 400 Invalid JSON.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("application/json"),
    "{not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));

  // Empty body: 400 Empty request body.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages"),
    Some("application/json"),
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Empty request body"}));

  // The batch routes share the same reader (validator guard).
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/pages/batch"),
    Some("text/plain"),
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity against the Phase 0 captures
// ---------------------------------------------------------------------------

const PAGES_OPENAPI_FIXTURE: &str = include_str!("fixtures/phase0_pages_openapi.json");
const PAGES_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_pages_ai_tools.json");

/// Tools Bun documents but Rust deliberately does not mount yet:
/// none in the pages group — the diagram operations landed in
/// Round C and the page-attachments read in Phase 5 Round B.
const DEFERRED_TOOL_NAMES: [&str; 0] = [];

#[tokio::test]
async fn openapi_pages_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(PAGES_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 13, "fixture covers Round B + diagrams + page-attachments");

  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
  }
  // The document also carries the Phase 5 schedule/attachment/
  // settings reads (asserted against their own fixtures in
  // settings_api.rs / schedule_api.rs / attachments_api.rs) and the
  // Phase 7 import and upload/markdown operations (import_api.rs /
  // attachments_api.rs); the pages slice is exactly the fixture set.
  assert_eq!(rust_paths.len(), 26, "pages + import + schedule + attachments + settings paths");

  // Path order matches the Bun capture order (utoipa
  // `preserve_path_order`). The fixture's paths are in true capture
  // order — verified directly against the Phase 0 capture file
  // (`captures/openapi.json`: {id}/attachments, {id}/diagrams,
  // {id}/diagrams/{index}, {id}/convert, {id}/move, {id}/duplicate,
  // {id}/restore) — so this compares the spec against the capture,
  // not against ApiDoc's own registration order.
  let rust_order: Vec<&str> = rust_paths
    .keys()
    .filter(|path| bun_paths.contains_key(path.as_str()))
    .map(String::as_str)
    .collect();
  let bun_order: Vec<&str> = bun_paths.keys().map(String::as_str).collect();
  assert_eq!(rust_order, bun_order, "spec path order must match Bun capture");

  // Bun emits top-level `"components": {}`.
  assert_eq!(spec.get("components"), Some(&json!({})));

  // Deferred, undocumented and /health paths stay out of the
  // document, as Bun's generateSpecs skip leaves unannotated
  // routes out.
  for absent in [
    "/health",
    "/api/pages/trash",
    "/api/pages/{id}/backlinks",
    "/api/pages/{id}/links",
    "/api/pages/{id}/revisions",
    "/api/pages/{id}/revisions/{revId}/restore",
    "/api/pages/{id}/permanent",
    "/api/recovery/operations",
  ] {
    assert!(!rust_paths.contains_key(absent), "{absent} must be absent");
  }
}

#[tokio::test]
async fn ai_manifest_pages_group_matches_phase0_capture() {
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
  // The manifest also carries the Phase 5 schedule/settings tools
  // (asserted against their own fixtures in settings_api.rs /
  // schedule_api.rs); this test compares the pages group.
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
    .filter(|tool| {
      !DEFERRED_TOOL_NAMES.contains(&tool["name"].as_str().unwrap_or(""))
    })
    .cloned()
    .collect();
  assert_eq!(bun_tools.len(), 17, "ai-safe pages operations incl. diagrams + page-attachments");

  // Exact set, field-by-field. Operation order within a path is
  // not asserted (utoipa emits get/delete/patch for {id} where the
  // capture is get/patch/delete), but path order is: derivation
  // follows spec path order (`preserve_path_order`), and both the
  // fixture and ApiDoc now follow the Phase 0 capture order
  // (diagrams before convert), so the manifest path sequence
  // matches the capture order.
  let by_name = |tools: &[Value]| -> std::collections::BTreeMap<String, Value> {
    tools
      .iter()
      .map(|tool| (tool["name"].as_str().expect("tool name").to_string(), tool.clone()))
      .collect()
  };
  assert_eq!(by_name(&rust_tools), by_name(&bun_tools));
  let rust_paths: Vec<&str> = rust_tools
    .iter()
    .map(|tool| tool["path"].as_str().expect("tool path"))
    .collect();
  let bun_paths: Vec<&str> = bun_tools
    .iter()
    .map(|tool| tool["path"].as_str().expect("tool path"))
    .collect();
  assert_eq!(rust_paths, bun_paths, "manifest path order must match Bun capture");

  // Pages group off: no pages tools survive filtering (the Phase 5
  // schedule/settings groups stay on and keep their tools).
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":false,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  assert!(body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .all(|tool| !tool["path"].as_str().is_some_and(|p| p.starts_with("/api/pages"))));
  assert_eq!(body["groups"]["pages"], json!(false));

  // Disabled entirely: empty tools regardless of groups.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":false,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(false));
  assert_eq!(body["tools"], json!([]));
}
