use super::*;

const PAGES_OPENAPI_FIXTURE: &str = include_str!("../fixtures/phase0_pages_openapi.json");
const PAGES_TOOLS_FIXTURE: &str = include_str!("../fixtures/phase0_pages_ai_tools.json");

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
  assert_eq!(
    bun_paths.len(),
    13,
    "fixture covers Round B + diagrams + page-attachments"
  );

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
  assert_eq!(
    rust_paths.len(),
    26,
    "pages + import + schedule + attachments + settings paths"
  );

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
  assert_eq!(
    rust_order, bun_order,
    "spec path order must match Bun capture"
  );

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
    .filter(|tool| !DEFERRED_TOOL_NAMES.contains(&tool["name"].as_str().unwrap_or("")))
    .cloned()
    .collect();
  assert_eq!(
    bun_tools.len(),
    17,
    "ai-safe pages operations incl. diagrams + page-attachments"
  );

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
      .map(|tool| {
        (
          tool["name"].as_str().expect("tool name").to_string(),
          tool.clone(),
        )
      })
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
  assert_eq!(
    rust_paths, bun_paths,
    "manifest path order must match Bun capture"
  );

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
    .all(|tool| !tool["path"]
      .as_str()
      .is_some_and(|p| p.starts_with("/api/pages"))));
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
