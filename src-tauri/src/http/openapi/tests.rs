//! Unit tests for the OpenAPI spec and AI tool manifest derivation.

use super::spec::{generate_spec, OPENAPI_DESCRIPTION};
use super::tools::{derive_ai_tools, tool_group_for_path};
use serde_json::{json, Value};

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
  assert_eq!(
    tools[0].get("path").and_then(Value::as_str),
    Some("/api/zeta")
  );
  assert_eq!(
    tools[0].get("description").and_then(Value::as_str),
    Some("Only a description")
  );
  assert_eq!(tools[0].get("parameters"), Some(&json!([])));
  assert!(tools[0].get("requestBody").is_some_and(|v| !v.is_null()));
  assert_eq!(
    tools[1].get("description").and_then(Value::as_str),
    Some("")
  );
  assert_eq!(
    tools[1].get("name").and_then(Value::as_str),
    Some("get_api_alpha")
  );
}

#[test]
fn generated_spec_info_is_exact_and_health_absent() {
  let (spec, text) = generate_spec().expect("the spec generates");
  assert_eq!(spec.get("openapi").and_then(Value::as_str), Some("3.1.0"));
  let info = &spec["info"];
  assert_eq!(
    info.get("title").and_then(Value::as_str),
    Some("RTWiki API")
  );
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
  assert_eq!(
    paths.len(),
    26,
    "pages + import + schedule + attachments + settings paths: {paths:?}"
  );
  assert!(
    !paths.contains_key("/health"),
    "/health must be absent: {paths:?}"
  );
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
  let (_, text2) = generate_spec().expect("the spec generates");
  assert_eq!(text, text2);
  // The derived manifest is exactly the thirty-one ai-safe operations
  // (seventeen pages incl. diagrams and page attachments, the import,
  // four schedule reads, five attachment operations, four settings reads).
  let tools = derive_ai_tools(&spec);
  assert_eq!(tools.len(), 31, "ai-safe operations: {tools:?}");
  assert!(tools
    .iter()
    .all(|tool| tool["path"].as_str().is_some_and(|path| {
      path.starts_with("/api/pages")
        || path.starts_with("/api/import")
        || path.starts_with("/api/schedule")
        || path.starts_with("/api/attachments")
        || path.starts_with("/api/settings")
    })));
}
