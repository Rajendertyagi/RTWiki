//! Phase 1 task 10 OpenAPI/AI-manifest parity spike (ADR-060, plan §2.2/§3.1).
//!
//! Headless, in-process proofs via `tower::ServiceExt::oneshot` that the
//! utoipa-generated spec and the tag-derived tool manifest reproduce the
//! STRUCTURE of the Bun manifest (`src/server/openapi/index.ts`
//! `deriveAiTools`, `src/server/app.ts` `/api/ai/tools`): Bun-shaped tool
//! entries, path+query parameters, inline JSON and multipart request
//! bodies, `/health` exclusion, group filtering, and byte-identical
//! repeated `/openapi.json` reads.
//!
//! Captures: when `RTWIKI_PARITY_CAPTURE_DIR` is set, this test writes the
//! raw `/openapi.json` and `/api/ai/tools` bodies (all / one group / other
//! group / disabled) there for field-by-field comparison against the Bun
//! Phase 0 captures. Unset (normal `cargo test`) it writes nothing.

use axum::http::{Method, Request, StatusCode};
use axum::Router;
use rtwiki_lib::spike::{
  build_router, tool_group_for_path, tools_from_spec, tools_from_spec_for_group,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

/// Upper bound for every oneshot / body-collect await in this file.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY_BYTES: usize = 1024 * 1024;

async fn oneshot(router: Router, request: Request<axum::body::Body>) -> (StatusCode, String) {
  let response = timeout(TIMEOUT, router.oneshot(request))
    .await
    .unwrap_or_else(|_| panic!("oneshot timed out"))
    .expect("oneshot must succeed");
  let status = response.status();
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), MAX_BODY_BYTES),
  )
  .await
  .expect("reading body must not time out")
  .expect("response body must collect");
  (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn get(router: Router, uri: &str) -> (StatusCode, String) {
  let request = Request::builder()
    .method(Method::GET)
    .uri(uri)
    .body(axum::body::Body::empty())
    .expect("build GET request");
  oneshot(router, request).await
}

fn parse_json(body: &str, what: &str) -> Value {
  serde_json::from_str(body)
    .unwrap_or_else(|err| panic!("{what} must be JSON: {err}; body: {body}"))
}

fn tool_by_path<'a>(tools: &'a [Value], path: &str) -> &'a Value {
  tools
    .iter()
    .find(|t| t.get("path").and_then(Value::as_str) == Some(path))
    .unwrap_or_else(|| panic!("tool for {path} must exist; tools: {tools:?}"))
}

fn param_by_name<'a>(tool: &'a Value, name: &str) -> &'a Value {
  tool
    .get("parameters")
    .and_then(Value::as_array)
    .expect("tool parameters must be an array")
    .iter()
    .find(|p| p.get("name").and_then(Value::as_str) == Some(name))
    .unwrap_or_else(|| panic!("parameter {name} must exist; tool: {tool}"))
}

fn write_capture(name: &str, body: &str) {
  if let Ok(dir) = std::env::var("RTWIKI_PARITY_CAPTURE_DIR") {
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create capture dir");
    std::fs::write(dir.join(name), body).expect("write capture");
  }
}

#[tokio::test]
async fn openapi_and_tools_reproduce_bun_structure() {
  let router = build_router(None);

  // Repeated /openapi.json reads are byte-identical (Bun caches one
  // generation; the spike clones one Value — same observable guarantee).
  let (status, spec_body_1) = get(router.clone(), "/openapi.json").await;
  assert_eq!(status, StatusCode::OK);
  let (status, spec_body_2) = get(router.clone(), "/openapi.json").await;
  assert_eq!(status, StatusCode::OK);
  assert_eq!(
    spec_body_1, spec_body_2,
    "/openapi.json reads must be byte-identical"
  );
  write_capture("openapi.json", &spec_body_1);

  let spec = parse_json(&spec_body_1, "/openapi.json");
  let paths = spec
    .get("paths")
    .and_then(Value::as_object)
    .expect("spec must have paths");
  for expected in [
    "/health",
    "/api/spike/ping",
    "/api/spike/pages/{id}",
    "/api/spike/pages",
    "/api/spike/attachments",
  ] {
    assert!(
      paths.contains_key(expected),
      "spec paths must contain {expected}: {paths:?}"
    );
  }
  // /health is present in the spec but untagged.
  let health_tags = paths["/health"]["get"].get("tags");
  assert!(
    health_tags.is_none_or(|tags| !tags
      .as_array()
      .is_some_and(|a| a.iter().any(|t| t.as_str() == Some("ai-safe")))),
    "/health must not be ai-safe tagged: {health_tags:?}"
  );

  // All tools (Bun: enabled, every group on).
  let (status, all_body) = get(router.clone(), "/api/ai/tools").await;
  assert_eq!(status, StatusCode::OK);
  write_capture("ai-tools-all.json", &all_body);
  let all = parse_json(&all_body, "/api/ai/tools (all)");
  let tools = all
    .get("tools")
    .and_then(Value::as_array)
    .expect("tools must be an array")
    .clone();
  assert_eq!(tools.len(), 4, "ping + 3 parity routes: {tools:?}");
  assert_eq!(all.get("enabled").and_then(Value::as_bool), Some(true));

  // Every Bun-shaped field is present on every tool.
  for tool in &tools {
    let name = tool.get("name").and_then(Value::as_str).unwrap_or("");
    assert!(!name.is_empty(), "tool name must be non-empty: {tool}");
    let description = tool
      .get("description")
      .and_then(Value::as_str)
      .unwrap_or("");
    assert!(
      !description.is_empty(),
      "tool description must be non-empty: {tool}"
    );
    assert!(
      matches!(
        tool.get("method").and_then(Value::as_str),
        Some("GET" | "POST")
      ),
      "tool method must be GET/POST: {tool}"
    );
    let path = tool.get("path").and_then(Value::as_str).unwrap_or("");
    assert!(
      path.starts_with("/api/spike/"),
      "tool path must be a spike path: {tool}"
    );
    assert!(
      tool.get("parameters").is_some_and(Value::is_array),
      "parameters array: {tool}"
    );
    assert!(
      tool.get("requestBody").is_some(),
      "requestBody key must exist: {tool}"
    );
    assert_ne!(path, "/health", "/health must be excluded from tools");
  }

  // GET with path + query parameters (Bun analogue: GET /api/pages/{id}
  // plus GET /api/pages?q=&limit=).
  let get_page = tool_by_path(&tools, "/api/spike/pages/{id}");
  assert_eq!(get_page.get("method").and_then(Value::as_str), Some("GET"));
  assert_eq!(
    get_page.get("name").and_then(Value::as_str),
    Some("getApiSpikePagesById"),
    "explicit operation_id must become the Bun-style tool name: {get_page}"
  );
  let id = param_by_name(get_page, "id");
  assert_eq!(id.get("in").and_then(Value::as_str), Some("path"));
  assert_eq!(id.get("required").and_then(Value::as_bool), Some(true));
  assert!(
    id.get("schema").is_some_and(|s| s.get("type").is_some()),
    "id schema: {id}"
  );
  let q = param_by_name(get_page, "q");
  assert_eq!(q.get("in").and_then(Value::as_str), Some("query"));
  assert_eq!(
    q.get("required").and_then(Value::as_bool),
    Some(false),
    "q param: {q}"
  );
  let limit = param_by_name(get_page, "limit");
  assert_eq!(limit.get("in").and_then(Value::as_str), Some("query"));
  assert_eq!(
    limit.get("required").and_then(Value::as_bool),
    Some(false),
    "limit param: {limit}"
  );
  assert_eq!(
    limit
      .get("schema")
      .and_then(|s| s.get("type"))
      .and_then(Value::as_str),
    Some("integer"),
    "limit schema type: {limit}"
  );
  assert!(
    get_page.get("requestBody").is_some_and(Value::is_null),
    "GET requestBody must be null: {get_page}"
  );

  // POST with JSON body (Bun analogue: POST /api/pages).
  let create = tool_by_path(&tools, "/api/spike/pages");
  assert_eq!(create.get("method").and_then(Value::as_str), Some("POST"));
  let json_schema = &create["requestBody"]["content"]["application/json"]["schema"];
  assert_eq!(
    json_schema.get("type").and_then(Value::as_str),
    Some("object"),
    "JSON body schema must be inline object: {json_schema}"
  );
  assert!(
    json_schema["properties"].get("title").is_some(),
    "JSON body must carry title property: {json_schema}"
  );
  assert!(
    json_schema["required"]
      .as_array()
      .is_some_and(|r| r.iter().any(|v| v.as_str() == Some("title"))),
    "JSON body must require title: {json_schema}"
  );

  // POST with multipart file body (Bun analogue: POST /api/attachments).
  let upload = tool_by_path(&tools, "/api/spike/attachments");
  assert_eq!(upload.get("method").and_then(Value::as_str), Some("POST"));
  let mp_schema = &upload["requestBody"]["content"]["multipart/form-data"]["schema"];
  assert_eq!(
    mp_schema.get("type").and_then(Value::as_str),
    Some("object"),
    "multipart schema must be inline object: {mp_schema}"
  );
  let file = &mp_schema["properties"]["file"];
  assert_eq!(
    file.get("type").and_then(Value::as_str),
    Some("string"),
    "file property: {file}"
  );
  assert_eq!(
    file.get("format").and_then(Value::as_str),
    Some("binary"),
    "file property: {file}"
  );
  assert!(
    mp_schema["required"]
      .as_array()
      .is_some_and(|r| r.iter().any(|v| v.as_str() == Some("file"))),
    "multipart body must require file: {mp_schema}"
  );

  // Group filtering: all vs the spike group vs a group with no routes.
  let (status, spike_body) = get(router.clone(), "/api/ai/tools?group=spike").await;
  assert_eq!(status, StatusCode::OK);
  write_capture("ai-tools-group-spike.json", &spike_body);
  let spike_tools = parse_json(&spike_body, "/api/ai/tools?group=spike");
  assert_eq!(
    spike_tools
      .get("tools")
      .and_then(Value::as_array)
      .map(Vec::len),
    Some(4),
    "group=spike must keep every spike tool: {spike_tools}"
  );

  let (status, pages_body) = get(router.clone(), "/api/ai/tools?group=pages").await;
  assert_eq!(status, StatusCode::OK);
  write_capture("ai-tools-group-pages.json", &pages_body);
  let pages_tools = parse_json(&pages_body, "/api/ai/tools?group=pages");
  assert_eq!(
    pages_tools
      .get("tools")
      .and_then(Value::as_array)
      .map(Vec::len),
    Some(0),
    "group=pages must match no spike tool: {pages_tools}"
  );

  // Disabled (Bun: enabled=false → empty tools, enabled:false).
  let (status, disabled_body) = get(router.clone(), "/api/ai/tools?enabled=false").await;
  assert_eq!(status, StatusCode::OK);
  write_capture("ai-tools-disabled.json", &disabled_body);
  let disabled = parse_json(&disabled_body, "/api/ai/tools?enabled=false");
  assert_eq!(
    disabled.get("enabled").and_then(Value::as_bool),
    Some(false)
  );
  assert_eq!(
    disabled
      .get("tools")
      .and_then(Value::as_array)
      .map(Vec::len),
    Some(0)
  );
}

#[test]
fn manifest_is_derived_from_spec_not_a_hand_list() {
  // A synthetic spec the spike router has never seen: derivation must pick
  // up its ai-safe operation (with the Bun fallback name) and skip the
  // untagged one. A hand list could not do this.
  let synthetic = json!({
    "paths": {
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
  let tools = tools_from_spec(&synthetic);
  assert_eq!(tools.len(), 1, "only the ai-safe operation: {tools:?}");
  assert_eq!(
    tools[0].get("name").and_then(Value::as_str),
    Some("get_api_pages_id_")
  );
  assert_eq!(
    tools[0].get("description").and_then(Value::as_str),
    Some("Synthetic page read")
  );
  assert_eq!(tools[0].get("method").and_then(Value::as_str), Some("GET"));
  assert!(tools[0].get("requestBody").is_some_and(Value::is_null));

  // Group derivation mirrors Bun: first segment after /api/.
  assert_eq!(tool_group_for_path("/api/pages/{id}"), "pages");
  assert_eq!(tool_group_for_path("/api/spike/pages"), "spike");
  assert_eq!(tool_group_for_path("/health"), "");
  assert_eq!(
    tools_from_spec_for_group(&synthetic, Some("pages")).len(),
    1
  );
  assert_eq!(
    tools_from_spec_for_group(&synthetic, Some("attachments")).len(),
    0
  );
  assert_eq!(tools_from_spec_for_group(&synthetic, None).len(), 1);
}

#[tokio::test]
async fn parity_handlers_answer_real_requests() {
  let router = build_router(None);

  // GET path + query.
  let (status, body) = get(router.clone(), "/api/spike/pages/abc?q=hi&limit=3").await;
  assert_eq!(status, StatusCode::OK);
  let json = parse_json(&body, "GET spike page");
  assert_eq!(json.get("id").and_then(Value::as_str), Some("abc"));
  assert_eq!(json.get("q").and_then(Value::as_str), Some("hi"));
  assert_eq!(json.get("limit").and_then(Value::as_i64), Some(3));

  // POST JSON.
  let request = Request::builder()
    .method(Method::POST)
    .uri("/api/spike/pages")
    .header("content-type", "application/json")
    .body(axum::body::Body::from(r#"{"title":"Spike","content":"x"}"#))
    .expect("build POST JSON request");
  let (status, body) = oneshot(router.clone(), request).await;
  assert_eq!(status, StatusCode::CREATED, "body: {body}");
  assert_eq!(
    parse_json(&body, "POST spike page")
      .get("title")
      .and_then(Value::as_str),
    Some("Spike")
  );

  // POST multipart with one file field.
  let boundary = "spike-boundary-42";
  let payload = format!(
    "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello spike\r\n--{boundary}--\r\n"
  );
  let request = Request::builder()
    .method(Method::POST)
    .uri("/api/spike/attachments")
    .header(
      "content-type",
      format!("multipart/form-data; boundary={boundary}"),
    )
    .body(axum::body::Body::from(payload))
    .expect("build POST multipart request");
  let (status, body) = oneshot(router, request).await;
  assert_eq!(status, StatusCode::CREATED, "body: {body}");
  let json = parse_json(&body, "POST spike attachment");
  assert_eq!(
    json.get("filename").and_then(Value::as_str),
    Some("note.txt")
  );
  assert_eq!(json.get("size").and_then(Value::as_u64), Some(11));
}
