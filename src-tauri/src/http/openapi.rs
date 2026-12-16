//! OpenAPI document and AI tool manifest (Phase 4 tasks 11–13) —
//! port of `src/server/openapi/index.ts` plus the `/health`,
//! `/openapi.json` and `/api/ai/tools` handlers from `src/server/app.ts`.
//!
//! Production rules carried from the Phase 1 parity gaps (plan §3.1):
//! - `operationId`s are pinned camelCase at the annotation site
//!   (Round B routes follow `getHealth` here);
//! - parameters and request bodies are declared explicitly/inline at
//!   the annotation site, never derived from handler signatures;
//! - the manifest is derived from the generated spec by the
//!   `ai-safe` tag — there is no second hand-authored tool list, and
//!   no caller-supplied `?group=`/`?enabled=` override (that was
//!   spike-only and must not ship);
//! - derivation preserves Bun's spec iteration order (no sorting).
//!
//! Round A shipped only `/health` (untagged); Round B adds the
//! thirteen documented `ai-safe` page operations from
//! `features/pages/routes.rs`, Round C the three diagram
//! operations, Phase 5 Round A the four schedule reads and four
//! settings reads (Bun documents no writes for either family), and
//! Phase 5 Round B the page-attachments read plus the three
//! attachment reads (upload and `/markdown` stay deferred to
//! Phase 7, absent here exactly as they are unmounted).
//! Undocumented operations are never annotated, so —
//! as with Bun's `generateSpecs` skip — they stay out of the
//! document and the manifest entirely. `/health` itself is
//! unannotated too: Bun's document has no `/health` path at all
//! (the route carries no `describeRoute` metadata), so the Rust
//! document must not invent one (Round C correction).

use crate::core::config::{APP_NAME, APP_VERSION, HEALTH_PATH};
use crate::core::error::not_found_response;
use crate::core::state::AppState;
use crate::features::settings::repo::AiToolsSettings;
use axum::{
  body::Body,
  extract::{Request, State},
  http::{header, HeaderValue, Method, StatusCode},
  response::{IntoResponse, Response},
  Json,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use utoipa::OpenApi;

/// The one tag that marks an operation safe to expose to external AI
/// tools (`AI_SAFE_TAG`, `openapi/index.ts:22`).
pub const AI_SAFE_TAG: &str = "ai-safe";

/// OpenAPI document metadata, defined once (`OPENAPI_DOCUMENTATION`,
/// `openapi/index.ts:101-109`): title, version and description are
/// byte-exact Bun values.
pub const OPENAPI_TITLE: &str = "RTWiki API";
pub const OPENAPI_VERSION: &str = APP_VERSION;
pub const OPENAPI_DESCRIPTION: &str = "RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent.";
pub const OPENAPI_SPEC_VERSION: &str = "3.1.0";

/// `GET /health` (`app.ts:248-272`): cheap liveness only — a
/// `SELECT 1` round-trip, never the startup integrity check. The
/// timestamp is taken before the probe, as Bun does. Deliberately
/// unannotated: Bun's route carries no `describeRoute` metadata, so
/// `generateSpecs` skips it and `/openapi.json` has no `/health`
/// path — the Rust document matches by leaving this handler out of
/// `ApiDoc` entirely (Round C correction; the handler's behaviour
/// is unchanged). Non-GET methods answer the router `notFound`
/// body, matching Bun (the route is GET-only and every other
/// method falls through to `notFound`).
pub async fn health(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  // Hono GET routes also answer HEAD; every other method falls
  // through to notFound, as Bun's does.
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let timestamp = chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  let ready = state
    .db
    .submit(|conn| {
      conn.query_row("SELECT 1", [], |_| Ok(()))?;
      Ok(())
    })
    .await
    .is_ok();
  let (status, ready_flag) = if ready {
    (StatusCode::OK, true)
  } else {
    (StatusCode::SERVICE_UNAVAILABLE, false)
  };
  (
    status,
    Json(json!({
      "status": if ready_flag { "ok" } else { "error" },
      "app": APP_NAME,
      "version": APP_VERSION,
      "db": { "ready": ready_flag },
      "time": timestamp,
    })),
  )
    .into_response()
}

/// The utoipa document definition. `info` is pinned to Bun's
/// `OPENAPI_DOCUMENTATION` values; [`generate_spec`] re-asserts them
/// from the constants above so the served document cannot drift from
/// the single definition.
#[derive(OpenApi)]
#[openapi(
  info(
    title = "RTWiki API",
    version = "0.1.0",
    description = "RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent."
  ),
  paths(
    crate::features::pages::routes::list_pages,
    crate::features::pages::routes::create_page,
    crate::features::pages::routes::create_pages_batch,
    crate::features::pages::routes::batch_delete,
    crate::features::pages::routes::batch_move,
    crate::features::pages::routes::batch_restore,
    crate::features::pages::routes::get_page,
    crate::features::pages::routes::update_page,
    crate::features::pages::routes::delete_page,
    crate::features::attachments::routes::list_page_attachments,
    crate::features::pages::routes::list_diagrams,
    crate::features::pages::routes::get_diagram,
    crate::features::pages::routes::update_diagram,
    crate::features::pages::routes::convert_page,
    crate::features::pages::routes::move_page,
    crate::features::pages::routes::duplicate_page,
    crate::features::pages::routes::restore_page,
    crate::features::import::routes::import_file,
    crate::features::schedule::routes::list_entries,
    crate::features::schedule::routes::get_entry,
    crate::features::schedule::routes::list_reminders,
    crate::features::schedule::routes::get_reminder,
    crate::features::attachments::routes::upload_attachment,
    crate::features::attachments::routes::list_attachments,
    crate::features::attachments::routes::download_attachment,
    crate::features::attachments::routes::get_attachment_text,
    crate::features::attachments::routes::get_attachment_markdown,
    crate::features::settings::routes::get_server_settings,
    crate::features::settings::routes::get_desktop_settings,
    crate::features::settings::routes::get_appearance_settings,
    crate::features::settings::routes::get_ai_tools_settings,
  )
)]
struct ApiDoc;

/// Generates the OpenAPI document once (Bun caches one generation so
/// two reads are byte-identical, `app.ts:344-355`). Returns the spec
/// as a JSON value and its serialised string; the router serves the
/// string verbatim.
pub fn generate_spec() -> (Value, String) {
  let mut spec = serde_json::to_value(ApiDoc::openapi()).unwrap_or_else(|_| json!({}));
  // Re-assert the single-definition info/openapi fields.
  if let Some(obj) = spec.as_object_mut() {
    obj.insert(
      "openapi".to_string(),
      Value::String(OPENAPI_SPEC_VERSION.to_string()),
    );
    let mut info = Map::new();
    info.insert("title".to_string(), Value::String(OPENAPI_TITLE.to_string()));
    info.insert(
      "version".to_string(),
      Value::String(OPENAPI_VERSION.to_string()),
    );
    info.insert(
      "description".to_string(),
      Value::String(OPENAPI_DESCRIPTION.to_string()),
    );
    obj.insert("info".to_string(), Value::Object(info));
    // Bun emits a top-level `"components": {}` (Phase 0 capture:
    // openapi, info, components, paths); utoipa omits the empty
    // components object, so add it when absent, in Bun's position.
    if !obj.contains_key("components") {
      obj.shift_insert(2, "components".to_string(), Value::Object(Map::new()));
    }
  }
  // utoipa emits `tags: []` for untagged operations and may emit
  // `parameters: []` for parameterless ones; Bun omits both keys.
  // Drop the empty forms so "untagged"/"no parameters" is
  // represented the Bun way (derivation treats both identically).
  if let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) {
    for item in paths.values_mut() {
      if let Some(operations) = item.as_object_mut() {
        for operation in operations.values_mut() {
          if let Some(op) = operation.as_object_mut() {
            if op
              .get("tags")
              .and_then(Value::as_array)
              .is_some_and(|tags| tags.is_empty())
            {
              op.shift_remove("tags");
            }
            if op
              .get("parameters")
              .and_then(Value::as_array)
              .is_some_and(|params| params.is_empty())
            {
              op.shift_remove("parameters");
            }
            // utoipa renders `i64` parameters with `"format": "int64"`;
            // Bun's Zod-derived schemas never carry a format on
            // integers. Drop it so parameter schemas match the
            // capture shapes exactly.
            if let Some(params) = op.get_mut("parameters").and_then(Value::as_array_mut) {
              for param in params.iter_mut() {
                if let Some(schema) = param
                  .get_mut("schema")
                  .and_then(Value::as_object_mut)
                {
                  if schema.get("format").and_then(Value::as_str) == Some("int64") {
                    schema.shift_remove("format");
                  }
                }
              }
            }
          }
        }
      }
    }
  }
  let text = serde_json::to_string(&spec).unwrap_or_else(|_| "{}".to_string());
  (spec, text)
}

/// `GET /openapi.json` (`app.ts:352-355`): the cached spec string with
/// `content-type: application/json`. Non-GET answers `notFound`, as
/// Bun's fall-through does.
pub async fn openapi_json(spec_json: Arc<String>, req: Request<Body>) -> Response {
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let mut response = Response::new(Body::from((*spec_json).clone()));
  response.headers_mut().insert(
    header::CONTENT_TYPE,
    HeaderValue::from_static("application/json"),
  );
  response
}

/// One derived tool (`AiTool`, `openapi/index.ts:162-169`). Every
/// field comes from the operation in the cached spec.
pub fn derive_ai_tools(spec: &Value) -> Vec<Value> {
  let mut tools: Vec<Value> = Vec::new();
  let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
    return tools;
  };
  for (path, path_item) in paths {
    let Some(operations) = path_item.as_object() else {
      continue;
    };
    for (method, operation) in operations {
      if operation.is_null() {
        continue;
      }
      let tagged = operation
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some(AI_SAFE_TAG)));
      if !tagged {
        continue;
      }
      let name = match operation.get("operationId") {
        Some(Value::String(id)) => id.clone(),
        _ => fallback_tool_name(method, path),
      };
      let description = match operation.get("summary") {
        Some(value) if !value.is_null() => value.clone(),
        _ => match operation.get("description") {
          Some(value) if !value.is_null() => value.clone(),
          _ => Value::String(String::new()),
        },
      };
      let parameters = match operation.get("parameters") {
        Some(value) if !value.is_null() => value.clone(),
        _ => json!([]),
      };
      let request_body = match operation.get("requestBody") {
        Some(value) => value.clone(),
        None => Value::Null,
      };
      let mut tool = Map::new();
      tool.insert("name".to_string(), Value::String(name));
      tool.insert("description".to_string(), description);
      tool.insert(
        "method".to_string(),
        Value::String(method.to_uppercase()),
      );
      tool.insert("path".to_string(), Value::String(path.clone()));
      tool.insert("parameters".to_string(), parameters);
      tool.insert("requestBody".to_string(), request_body);
      tools.push(Value::Object(tool));
    }
  }
  tools
}

/// Bun's fallback tool name (`openapi/index.ts:184`):
/// `` `${method.toLowerCase()}${path.replace(/[^A-Za-z0-9]+/g, '_')}` ``
/// — each run of non-alphanumerics collapses to one underscore.
fn fallback_tool_name(method: &str, path: &str) -> String {
  let mut sanitized = String::with_capacity(path.len());
  let mut in_run = false;
  for ch in path.chars() {
    if ch.is_ascii_alphanumeric() {
      sanitized.push(ch);
      in_run = false;
    } else if !in_run {
      sanitized.push('_');
      in_run = true;
    }
  }
  format!("{}{sanitized}", method.to_lowercase())
}

/// The AI-tool group of a path: the first segment after `/api/`
/// (`/^\/api\/([^/]+)/`, `app.ts:370-372`). Paths outside `/api/`
/// (or `/api/` itself) have group `""`, which no enabled group map
/// contains.
pub fn tool_group_for_path(path: &str) -> &str {
  match path.strip_prefix("/api/") {
    Some(rest) => rest.split('/').next().unwrap_or(""),
    None => "",
  }
}

/// `GET /api/ai/tools` (`app.ts:357-375`): derives tools from the
/// cached spec, then applies the DB `ai.tools` settings. A settings
/// read failure answers the catch-all `{enabled:false, groups:{}}`
/// (empty groups, not defaults). Disabled → empty tools. Enabled →
/// only tools whose group is enabled. No query parameters are read:
/// group/enabled come from the DB only. Non-GET answers `notFound`.
pub async fn ai_tools(
  spec: Arc<Value>,
  state: Arc<AppState>,
  req: Request<Body>,
) -> Response {
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let all_tools = derive_ai_tools(&spec);
  let settings: AiToolsSettings = match state.read_ai_tools_settings().await {
    Ok(settings) => settings,
    Err(_) => AiToolsSettings {
      enabled: false,
      groups: Vec::new(),
    },
  };
  if !settings.enabled {
    return Json(json!({
      "tools": [],
      "enabled": false,
      "groups": settings.groups_json(),
    }))
    .into_response();
  }
  let tools: Vec<Value> = all_tools
    .into_iter()
    .filter(|tool| {
      let path = tool.get("path").and_then(Value::as_str).unwrap_or("");
      settings.group_enabled(tool_group_for_path(path))
    })
    .collect();
  Json(json!({
    "tools": tools,
    "enabled": true,
    "groups": settings.groups_json(),
  }))
  .into_response()
}

/// The health path constant, re-exported so the router mounts the
/// handler at the one defined path.
pub const HEALTH_ROUTE: &str = HEALTH_PATH;

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn derivation_matches_bun_on_synthetic_spec() {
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
    let tools = derive_ai_tools(&synthetic);
    assert_eq!(tools.len(), 1, "only the ai-safe operation: {tools:?}");
    assert_eq!(tools[0].get("name").and_then(Value::as_str), Some("get_api_pages_id_"));
    assert_eq!(
      tools[0].get("description").and_then(Value::as_str),
      Some("Synthetic page read")
    );
    assert_eq!(tools[0].get("method").and_then(Value::as_str), Some("GET"));
    assert!(tools[0].get("requestBody").is_some_and(Value::is_null));
    assert_eq!(tool_group_for_path("/api/pages/{id}"), "pages");
    assert_eq!(tool_group_for_path("/health"), "");
    assert_eq!(tool_group_for_path("/api/"), "");
    assert_eq!(tool_group_for_path("/api"), "");
  }

  #[test]
  fn derivation_fallbacks_and_order() {
    // No summary -> description; neither -> "". No parameters -> [];
    // no requestBody -> null. Insertion order preserved (Bun does
    // not sort): zeta before alpha stays zeta before alpha.
    let synthetic = json!({
      "paths": {
        "/api/zeta": {
          "post": {
            "tags": ["ai-safe"],
            "description": "Only a description",
            "requestBody": {"content": {"application/json": {"schema": {"type": "object"}}}}
          }
        },
        "/api/alpha": {
          "get": { "tags": ["ai-safe"] }
        }
      }
    });
    let tools = derive_ai_tools(&synthetic);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].get("path").and_then(Value::as_str), Some("/api/zeta"));
    assert_eq!(
      tools[0].get("description").and_then(Value::as_str),
      Some("Only a description")
    );
    assert_eq!(tools[0].get("parameters"), Some(&json!([])));
    assert!(tools[0].get("requestBody").is_some_and(|v| !v.is_null()));
    assert_eq!(tools[1].get("description").and_then(Value::as_str), Some(""));
    assert_eq!(tools[1].get("name").and_then(Value::as_str), Some("get_api_alpha"));
  }

  #[test]
  fn generated_spec_info_is_exact_and_health_absent() {
    let (spec, text) = generate_spec();
    assert_eq!(spec.get("openapi").and_then(Value::as_str), Some("3.1.0"));
    let info = &spec["info"];
    assert_eq!(info.get("title").and_then(Value::as_str), Some("RTWiki API"));
    assert_eq!(info.get("version").and_then(Value::as_str), Some("0.1.0"));
    assert_eq!(
      info.get("description").and_then(Value::as_str),
      Some(OPENAPI_DESCRIPTION)
    );
    let paths = spec["paths"].as_object().expect("paths");
    // The Phase 4-5 paths plus the Phase 7 import and attachment upload /
    // Markdown operations (twenty-six paths, thirty-one operations).
    // Bun's document has no `/health` path (unannotated routes are skipped by
    // `generateSpecs`), so neither does this one.
    assert_eq!(paths.len(), 26, "pages + import + schedule + attachments + settings paths: {paths:?}");
    assert!(!paths.contains_key("/health"), "/health must be absent: {paths:?}");
    assert!(paths.contains_key("/api/pages/{id}/diagrams"));
    assert!(paths.contains_key("/api/pages/{id}/diagrams/{index}"));
    assert!(paths.contains_key("/api/pages/{id}/attachments"));
    assert!(paths.contains_key("/api/import"));
    assert!(paths.contains_key("/api/schedule/entries"));
    assert!(paths.contains_key("/api/attachments"));
    assert!(paths.contains_key("/api/attachments/{id}"));
    assert!(paths.contains_key("/api/attachments/{id}/text"));
    assert!(paths.contains_key("/api/attachments/{id}/markdown"));
    assert!(paths.contains_key("/api/settings/ai-tools"));
    // Bun emits top-level `"components": {}`; utoipa omits it, so
    // generate_spec adds it (see normalization above).
    assert_eq!(spec.get("components"), Some(&json!({})));
    // Path order matches the Phase 0 Bun capture (preserve_path_order
    // feature; ApiDoc paths are listed in capture order — verified
    // directly against the capture file: attachments, diagrams,
    // diagrams/{index}, then convert, move, duplicate, restore).
    let ordered: Vec<&str> = paths.keys().map(String::as_str).collect();
    assert_eq!(
      ordered,
      [
        "/api/pages",
        "/api/pages/batch",
        "/api/pages/batch-delete",
        "/api/pages/batch-move",
        "/api/pages/batch-restore",
        "/api/pages/{id}",
        "/api/pages/{id}/attachments",
        "/api/pages/{id}/diagrams",
        "/api/pages/{id}/diagrams/{index}",
        "/api/pages/{id}/convert",
        "/api/pages/{id}/move",
        "/api/pages/{id}/duplicate",
        "/api/pages/{id}/restore",
        "/api/import",
        "/api/schedule/entries",
        "/api/schedule/entries/{id}",
        "/api/schedule/reminders",
        "/api/schedule/reminders/{id}",
        "/api/attachments",
        "/api/attachments/{id}",
        "/api/attachments/{id}/text",
        "/api/attachments/{id}/markdown",
        "/api/settings/server",
        "/api/settings/desktop",
        "/api/settings/appearance",
        "/api/settings/ai-tools",
      ],
      "spec path order must match the Bun capture"
    );
    // Byte-stable: regenerating yields the identical string.
    let (_, text2) = generate_spec();
    assert_eq!(text, text2);
    // The derived manifest is exactly the thirty-one ai-safe operations
    // (seventeen pages incl. diagrams and page attachments, the import,
    // four schedule reads, five attachment operations, four settings reads).
    let tools = derive_ai_tools(&spec);
    assert_eq!(tools.len(), 31, "ai-safe operations: {tools:?}");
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
}
