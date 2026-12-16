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

// ---------------------------------------------------------------------------
// Pages CRUD + batch + trash/restore envelope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_pages_crud_batch_trash_restore() {
  let fx = make_fixture();
  let r = &fx.router;

  // List + query refusal.
  let res = get(r, "/api/pages").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages");
  assert_eq!(json_body(&res)["total"], json!(0));
  let res = get(r, "/api/pages?limit=0").await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "GET /api/pages?limit=0");

  // Create + validation refusal.
  let page = create_ok(r, json!({"title": "Sweep Page"})).await;
  let id = page["id"].as_str().expect("id").to_string();
  let res = post_json(r, "/api/pages", &json!({})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages {}");

  // Batch create + refusal.
  let res = post_json(r, "/api/pages/batch", &json!({"pages": [{"title": "B1"}]})).await;
  assert_ok(&res, StatusCode::CREATED, true, "POST /api/pages/batch");
  let batch_id = json_body(&res)["pages"][0]["id"].as_str().expect("id").to_string();
  let res = post_json(r, "/api/pages/batch", &json!({"pages": []})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages/batch []");

  // Batch move (root → root is a valid no-op move) + refusal.
  let res = post_json(
    r,
    "/api/pages/batch-move",
    &json!({"moves": [{"id": batch_id, "newParentId": null, "newPosition": 0}]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-move");
  assert_eq!(json_body(&res)["movedIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-move", &json!({"moves": []})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages/batch-move []");

  // Get + missing.
  let res = get(r, &format!("/api/pages/{id}")).await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages/{id}");
  let res = get(r, &format!("/api/pages/{MISSING}")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET missing page");
  assert_eq!(json_body(&res), json!({"error": "Page not found"}));

  // Update + CAS + validation.
  let res = patch_json(r, &format!("/api/pages/{id}"), &json!({"title": "Renamed", "version": 1})).await;
  assert_ok(&res, StatusCode::OK, true, "PATCH /api/pages/{id}");
  let res = patch_json(r, &format!("/api/pages/{id}"), &json!({"title": "Stale", "version": 1})).await;
  assert_error(&res, StatusCode::CONFLICT, true, "PATCH stale version");
  let res = patch_json(r, &format!("/api/pages/{id}"), &json!({"title": "NoVersion"})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "PATCH without version");

  // Duplicate + missing duplicate.
  let res = post_json(r, &format!("/api/pages/{id}/duplicate"), &json!({})).await;
  assert_ok(&res, StatusCode::CREATED, true, "POST duplicate");
  let res = post_json(r, &format!("/api/pages/{MISSING}/duplicate"), &json!({})).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "POST duplicate missing");

  // Trash (single + batch), trash list, restore (batch + single).
  let res = delete(r, &format!("/api/pages/{batch_id}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE /api/pages/{id}");
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = delete(r, &format!("/api/pages/{batch_id}")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "DELETE already trashed");
  let res = get(r, "/api/pages/trash").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages/trash");
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = post_json(r, "/api/pages/batch-restore", &json!({"ids": [batch_id]})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-restore");
  assert_eq!(json_body(&res)["restoredIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-restore", &json!({"ids": []})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages/batch-restore []");
  let res = post_json(r, "/api/pages/batch-delete", &json!({"ids": [batch_id]})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-delete");
  assert_eq!(json_body(&res)["trashedIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-delete", &json!({"ids": []})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages/batch-delete []");
  let res = post_json(r, &format!("/api/pages/{batch_id}/restore"), &json!({})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/{id}/restore");
  let res = post_json(r, &format!("/api/pages/{batch_id}/restore"), &json!({})).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "POST restore living page");
  assert_eq!(json_body(&res), json!({"error": "Page not found in trash"}));

  // Wrong method on a known path: Bun falls through to notFound.
  let res = send(r, Method::PUT, &url("/api/pages"), Some("application/json"), "{}").await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "PUT /api/pages");
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}

// ---------------------------------------------------------------------------
// Hierarchy, conversion, links, revisions, permanent delete, recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_hierarchy_conversion_revisions_recovery() {
  let fx = make_fixture();
  let r = &fx.router;

  let parent = create_ok(r, json!({"title": "Parent"})).await;
  let parent_id = parent["id"].as_str().expect("id").to_string();
  let child = create_ok(
    r,
    json!({"title": "Child", "parentId": parent_id}),
  )
  .await;
  let child_id = child["id"].as_str().expect("id").to_string();

  // Move: to root succeeds; into itself refuses (hierarchy 400).
  let res = post_json(
    r,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": null, "newPosition": 0}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST move");
  assert!(json_body(&res)["page"].is_object());
  let child_version = json_body(&res)["page"]["version"].as_i64().expect("version");
  let res = post_json(
    r,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": child_id, "newPosition": 0}),
  )
  .await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST move into itself");

  // Convert: the lossless code(markdown) → markdown pair succeeds;
  // an unavailable pair refuses; missing page answers 404.
  let code_page = create_ok(
    r,
    json!({
      "title": "Code Page",
      "pageType": "code",
      "content": json!({"version": 1, "language": "markdown", "source": "# Heading\n\nBody."}).to_string()
    }),
  )
  .await;
  let code_id = code_page["id"].as_str().expect("id").to_string();
  let res = post_json(
    r,
    &format!("/api/pages/{code_id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": code_page["version"]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST convert");
  let converted = json_body(&res);
  assert_eq!(converted["page"]["pageType"], json!("markdown"));
  assert_eq!(
    converted["conversion"],
    json!({"from": "code", "to": "markdown", "lossy": false})
  );
  let converted_version = converted["page"]["version"].as_i64().expect("version");
  let res = post_json(
    r,
    &format!("/api/pages/{code_id}/convert"),
    &json!({"targetType": "html", "expectedVersion": converted_version}),
  )
  .await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST convert unavailable pair");
  let _ = child_version;
  let res = post_json(
    r,
    &format!("/api/pages/{MISSING}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "POST convert missing");

  // Backlinks / links envelopes (empty for an unlinked page).
  let res = get(r, &format!("/api/pages/{parent_id}/backlinks")).await;
  assert_ok(&res, StatusCode::OK, true, "GET backlinks");
  assert_eq!(json_body(&res), json!({"backlinks": []}));
  let res = get(r, &format!("/api/pages/{parent_id}/links")).await;
  assert_ok(&res, StatusCode::OK, true, "GET links");
  assert_eq!(json_body(&res), json!({"links": []}));

  // Revisions: update creates a snapshot; list + restore round-trip;
  // unknown page/revision refuse.
  let res = patch_json(
    r,
    &format!("/api/pages/{parent_id}"),
    &json!({"title": "Parent v2", "version": parent["version"]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "PATCH for revision");
  let res = get(r, &format!("/api/pages/{parent_id}/revisions")).await;
  assert_ok(&res, StatusCode::OK, true, "GET revisions");
  let revisions = json_body(&res)["revisions"].as_array().expect("revisions").clone();
  assert!(!revisions.is_empty(), "update must capture a revision");
  let rev_id = revisions[0]["id"].as_str().expect("revision id").to_string();
  let res = post_json(
    r,
    &format!("/api/pages/{parent_id}/revisions/{rev_id}/restore"),
    &json!({}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST revision restore");
  let res = get(r, &format!("/api/pages/{MISSING}/revisions")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET revisions missing page");
  let res = post_json(
    r,
    &format!("/api/pages/{parent_id}/revisions/{MISSING}/restore"),
    &json!({}),
  )
  .await;
  // An unknown snapshot is expired recovery data (410 + code), as
  // Bun's revision-restore route maps it (pages.ts:621-623).
  assert_error(&res, StatusCode::GONE, true, "POST revision restore unknown");
  assert_eq!(json_body(&res)["code"], json!("recovery_data_expired"));

  // Permanent delete: confirmation gate, then success after trashing.
  let res = delete(r, &format!("/api/pages/{child_id}/permanent")).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "DELETE permanent unconfirmed");
  assert_eq!(
    json_body(&res),
    json!({"error": "Permanent deletion requires confirmation", "code": "confirmation_required"})
  );
  let res = delete(r, &format!("/api/pages/{child_id}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE trash before permanent");
  let res = delete(r, &format!("/api/pages/{child_id}/permanent?confirm=permanent")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE permanent confirmed");
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Recovery operations list.
  let res = get(r, "/api/recovery/operations").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/recovery/operations");
  assert!(json_body(&res)["operations"].is_array());
}

// ---------------------------------------------------------------------------
// Diagram routes envelope (exact bodies in diagram_api.rs)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_diagram_routes_envelope() {
  let fx = make_fixture();
  let r = &fx.router;

  let page = create_ok(
    r,
    json!({
      "title": "Sweep Diagrams",
      "content": json!([{"type": "diagram", "content": "graph TD\n A --> B"}]).to_string()
    }),
  )
  .await;
  let id = page["id"].as_str().expect("id").to_string();
  let version = page["version"].as_i64().expect("version");

  let res = get(r, &format!("/api/pages/{id}/diagrams")).await;
  assert_ok(&res, StatusCode::OK, true, "GET diagrams");
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = get(r, &format!("/api/pages/{id}/diagrams/0")).await;
  assert_ok(&res, StatusCode::OK, true, "GET diagram 0");
  let res = get(r, &format!("/api/pages/{id}/diagrams/abc")).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "GET diagram bad index");
  let res = get(r, &format!("/api/pages/{id}/diagrams/9")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET diagram out of range");
  let res = get(r, &format!("/api/pages/{MISSING}/diagrams")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET diagrams missing page");

  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": version, "source": "graph LR\n A --> B"}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "PATCH diagram");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"version": version, "source": "stale"}),
  )
  .await;
  assert_error(&res, StatusCode::CONFLICT, true, "PATCH diagram stale");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}/diagrams/0"),
    &json!({"source": "x"}),
  )
  .await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "PATCH diagram invalid body");
}

// ---------------------------------------------------------------------------
// /health, /openapi.json, /api/ai/tools envelope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_health_openapi_ai_tools() {
  let fx = make_fixture();
  let r = &fx.router;

  // /health: outside /api/*, so no no-store filler; body shape exact.
  let res = get(r, "/health").await;
  assert_ok(&res, StatusCode::OK, false, "GET /health");
  let health = json_body(&res);
  assert_eq!(health["status"], json!("ok"));
  assert_eq!(health["db"]["ready"], json!(true));
  assert!(health["time"].is_string());

  // Non-GET /health falls through to notFound, still enveloped.
  let res = send(r, Method::POST, &url("/health"), None, "").await;
  assert_error(&res, StatusCode::NOT_FOUND, false, "POST /health");
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  // /openapi.json: byte-stable, no /health path, diagram paths present.
  let first = get(r, "/openapi.json").await;
  assert_ok(&first, StatusCode::OK, false, "GET /openapi.json");
  let second = get(r, "/openapi.json").await;
  assert_eq!(first.body, second.body, "repeated reads byte-identical");
  let spec = json_body(&first);
  let paths = spec["paths"].as_object().expect("paths");
  assert!(!paths.contains_key("/health"), "Bun spec has no /health path");
  assert!(paths.contains_key("/api/pages/{id}/diagrams"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams/{index}"));
  assert!(paths.contains_key("/api/pages/{id}/attachments"));

  // /api/ai/tools: default disabled envelope, then enabled manifest.
  let res = get(r, "/api/ai/tools").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/ai/tools (default)");
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(false));
  assert_eq!(body["tools"], json!([]));
  assert_eq!(body["groups"]["pages"], json!(true));

  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(r, "/api/ai/tools").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/ai/tools (enabled)");
  let tools = json_body(&res)["tools"].as_array().expect("tools").clone();
  assert_eq!(tools.len(), 31, "ai-safe tools: pages incl. diagrams + page-attachments, import, schedule, attachments, settings");
  assert!(tools.iter().all(|tool| tool["path"]
    .as_str()
    .is_some_and(|path| {
      path.starts_with("/api/pages")
        || path.starts_with("/api/import")
        || path.starts_with("/api/schedule")
        || path.starts_with("/api/attachments")
        || path.starts_with("/api/settings")
    })));
}

// ---------------------------------------------------------------------------
// Phase 5 Round C: diagnostics/shutdown envelope + deferred-route 404s
// (route reconciliation, tasks 9-10: every Bun-registered route is
// either ported or an approved exclusion answering Bun's notFound)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_diagnostics_shutdown_envelope() {
  let fx = make_fixture();
  let r = &fx.router;

  // Shutdown token issuance: 200 envelope, UUID-shaped token.
  let res = get(r, "/api/shutdown/token").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/shutdown/token");
  let token = json_body(&res)["token"].as_str().expect("token string").to_string();
  assert_eq!(token.len(), 36, "per-process UUID token: {token}");

  // Wrong token: 403 with Bun's exact body, still enveloped.
  let res = send(
    r,
    Method::POST,
    &url("/api/shutdown"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_error(&res, StatusCode::FORBIDDEN, true, "POST /api/shutdown no token");
  assert_eq!(json_body(&res), json!({"error": "Invalid shutdown token"}));

  // Diagnostics roots: GET answers Bun's 405, enveloped.
  let res = get(r, "/api/client-errors").await;
  assert_error(&res, StatusCode::METHOD_NOT_ALLOWED, true, "GET /api/client-errors");
  assert_eq!(json_body(&res), json!({"error": "Method not allowed"}));
  let res = get(r, "/api/client-debug-events").await;
  assert_error(&res, StatusCode::METHOD_NOT_ALLOWED, true, "GET /api/client-debug-events");

  // Valid diagnostics posts: 200 envelopes with Bun's success bodies.
  let res = post_json(
    r,
    "/api/client-errors",
    &json!({"event": "window_error", "correlationId": "sweep1234"}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/client-errors");
  assert_eq!(json_body(&res), json!({"ok": true, "id": "sweep1234"}));

  let res = post_json(
    r,
    "/api/client-debug-events",
    &json!({
      "session": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d",
      "events": [{"ts": 1700000000000u64, "cat": "ui", "evt": "ui_tab_select"}]
    }),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/client-debug-events");
  assert_eq!(json_body(&res), json!({"ok": true, "accepted": 1}));
}

#[tokio::test]
async fn sweep_deferred_routes_answer_bun_not_found() {
  let fx = make_fixture();
  let r = &fx.router;

  // Phase 7 routes are mounted now: their shared envelope and Bun's
  // pre-parse refusals are exercised here; exact bodies live in
  // `attachments_api.rs` / `import_api.rs`.
  let res = post_json(r, "/api/attachments", &json!({})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/attachments");
  assert_eq!(json_body(&res), json!({"error": "No file provided"}));

  let res = get(r, &format!("/api/attachments/{MISSING}/markdown")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET attachment markdown");
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  for path in ["/api/import", "/api/import/preview", "/api/import/file-note-revision"] {
    let res = post_json(r, path, &json!({})).await;
    assert_error(&res, StatusCode::UNSUPPORTED_MEDIA_TYPE, true, &format!("POST {path}"));
    assert_eq!(
      json_body(&res),
      json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
    );
  }
  let res = post_json(r, "/api/import/confirm", &json!({})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/import/confirm");
  assert_eq!(json_body(&res)["code"], json!("invalid_field"));
  // Discard is idempotent: an unknown preview id is a successful no-op.
  let res = delete(r, &format!("/api/import/preview/{MISSING}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE import preview");
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Phase 8 (backup/restore lifecycle): the whole backup family.
  let res = get(r, "/api/backup").await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET /api/backup (Phase 8)");
  assert_eq!(json_body(&res), json!({"error": "Not found"}));

  let res = get(r, "/api/backup/inspect?file=rtwiki-backup-daily").await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET /api/backup/inspect (Phase 8)");

  let res = send(
    r,
    Method::PUT,
    &url("/api/backup/settings"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "PUT /api/backup/settings (Phase 8)");

  for path in ["/api/backup/run", "/api/backup/restore"] {
    let res = post_json(r, path, &json!({})).await;
    assert_error(&res, StatusCode::NOT_FOUND, true, &format!("POST {path} (Phase 8)"));
    assert_eq!(json_body(&res), json!({"error": "Not found"}));
  }
}
