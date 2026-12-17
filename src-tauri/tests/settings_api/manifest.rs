use super::*;

const SETTINGS_OPENAPI_FIXTURE: &str = include_str!("../fixtures/phase0_settings_openapi.json");
const SETTINGS_TOOLS_FIXTURE: &str = include_str!("../fixtures/phase0_settings_ai_tools.json");

#[tokio::test]
async fn openapi_settings_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(SETTINGS_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 4, "fixture covers the four settings reads");
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
    // Bun documents the GET reads only: no write operations.
    assert_eq!(
      rust_item.as_object().expect("operations").len(),
      1,
      "{path}"
    );
    assert!(rust_item.get("get").is_some(), "{path}");
  }
  // Relative order matches the capture (schedule paths sit between
  // pages and settings in the full document).
  let rust_order: Vec<&str> = rust_paths
    .keys()
    .filter(|path| bun_paths.contains_key(path.as_str()))
    .map(String::as_str)
    .collect();
  let bun_order: Vec<&str> = bun_paths.keys().map(String::as_str).collect();
  assert_eq!(
    rust_order, bun_order,
    "settings path order must match Bun capture"
  );
}

#[tokio::test]
async fn ai_manifest_settings_group_matches_phase0_capture() {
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
  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/settings"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(SETTINGS_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(bun_tools.len(), 4, "ai-safe settings reads");
  // Order-sensitive: derivation follows spec path order, which
  // follows the Phase 0 capture order for this group.
  assert_eq!(rust_tools, bun_tools);

  // Settings group off: no settings tools survive.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":false,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert!(body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .all(|tool| !tool["path"]
      .as_str()
      .is_some_and(|p| p.starts_with("/api/settings"))));
}
