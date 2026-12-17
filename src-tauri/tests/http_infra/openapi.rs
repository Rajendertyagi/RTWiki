use super::*;

// ---------------------------------------------------------------------------
// OpenAPI + AI tools
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openapi_info_exact_and_byte_stable() {
  let fx = make_fixture(true);
  let first = get(&fx.router, "/openapi.json").await;
  assert_eq!(first.status, StatusCode::OK);
  assert_eq!(header_str(&first, "content-type"), Some("application/json"));
  let second = get(&fx.router, "/openapi.json").await;
  assert_eq!(first.body, second.body, "repeated reads byte-identical");

  let spec = json_body(&first);
  assert_eq!(spec.get("openapi").and_then(Value::as_str), Some("3.1.0"));
  let info = &spec["info"];
  assert_eq!(
    info.get("title").and_then(Value::as_str),
    Some("RTWiki API")
  );
  assert_eq!(info.get("version").and_then(Value::as_str), Some("0.1.0"));
  assert_eq!(
    info.get("description").and_then(Value::as_str),
    Some("RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent.")
  );
  let paths = spec["paths"].as_object().expect("paths");
  // The Phase 4-5 paths plus the Phase 7 import and attachment upload /
  // Markdown operations (twenty-six paths). Bun's document has no /health
  // path (unannotated routes are skipped by generateSpecs), so neither does
  // this one; the /health handler itself is unchanged (see health_exact_shape).
  assert_eq!(
    paths.len(),
    26,
    "pages + import + schedule + attachments + settings paths: {paths:?}"
  );
  assert!(
    !paths.contains_key("/health"),
    "/health must be absent: {paths:?}"
  );
  assert!(paths.contains_key("/api/pages"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams"));
  assert!(paths.contains_key("/api/pages/{id}/diagrams/{index}"));
  assert!(paths.contains_key("/api/schedule/entries"));
  assert!(paths.contains_key("/api/settings/server"));
}

#[tokio::test]
async fn ai_tools_settings_envelope() {
  let fx = make_fixture(true);
  let all_true = json!({
    "pages": true, "attachments": true, "schedule": true,
    "settings": true, "import": true
  });

  // Unset: Bun defaults (disabled, every group on).
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    json_body(&res),
    json!({"tools": [], "enabled": false, "groups": all_true})
  );

  // Caller-supplied overrides must not ship (spike-only inputs):
  // ?enabled=true changes nothing while the DB says disabled.
  let res = get(&fx.router, "/api/ai/tools?enabled=true&group=pages").await;
  assert_eq!(json_body(&res)["enabled"], json!(false));

  // Explicitly disabled with a group off.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":false,"groups":{"pages":false,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(false));
  assert_eq!(body["tools"], json!([]));
  assert_eq!(body["groups"]["pages"], json!(false));

  // Enabled with a group off: groups echo the stored map; no pages
  // tools survive, while the migrated schedule/settings groups
  // (still on) keep theirs.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":false,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  let tools = body["tools"].as_array().expect("tools");
  assert_eq!(
    tools.len(),
    14,
    "import + schedule + attachment + settings operations: {tools:?}"
  );
  assert!(tools.iter().all(|tool| {
    let path = tool["path"].as_str().expect("tool path");
    path.starts_with("/api/schedule")
      || path.starts_with("/api/attachments")
      || path.starts_with("/api/settings")
      || path.starts_with("/api/import")
  }));
  assert_eq!(body["groups"]["pages"], json!(false));
  assert_eq!(body["groups"]["import"], json!(true));

  // Partial stored value: missing groups fall back to default true.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":false}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert_eq!(body["groups"]["pages"], json!(false));
  assert_eq!(body["groups"]["schedule"], json!(true));

  // Invalid stored value: whole defaults.
  seed_setting(&fx.worker, "ai.tools", "not json").await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(
    json_body(&res),
    json!({"tools": [], "enabled": false, "groups": all_true})
  );
}

#[test]
fn derive_ai_tools_synthetic_spec() {
  // Mirrors the spike parity test: derivation from an unseen spec,
  // Bun fallback name, summary→description→"" chain, parameters
  // ?? [], requestBody ?? null, untagged excluded, order preserved.
  let synthetic = json!({
    "paths": {
      "/api/zeta": {
        "post": {
          "tags": ["ai-safe"],
          "description": "Only a description",
          "requestBody": {"content": {"application/json": {"schema": {"type": "object"}}}}
        }
      },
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
  assert_eq!(tools.len(), 2, "only ai-safe operations: {tools:?}");
  // Insertion order preserved (Bun does not sort).
  assert_eq!(
    tools[0].get("path").and_then(Value::as_str),
    Some("/api/zeta")
  );
  assert_eq!(
    tools[0].get("name").and_then(Value::as_str),
    Some("post_api_zeta")
  );
  assert_eq!(
    tools[0].get("description").and_then(Value::as_str),
    Some("Only a description")
  );
  assert_eq!(tools[0].get("parameters"), Some(&json!([])));
  assert!(tools[0].get("requestBody").is_some_and(|v| !v.is_null()));
  assert_eq!(
    tools[1].get("name").and_then(Value::as_str),
    Some("get_api_pages_id_")
  );
  assert_eq!(
    tools[1].get("description").and_then(Value::as_str),
    Some("Synthetic page read")
  );
  assert!(tools[1].get("requestBody").is_some_and(Value::is_null));
}
