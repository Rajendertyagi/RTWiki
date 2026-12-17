use super::*;

const SCHEDULE_OPENAPI_FIXTURE: &str = include_str!("../fixtures/phase0_schedule_openapi.json");
const SCHEDULE_TOOLS_FIXTURE: &str = include_str!("../fixtures/phase0_schedule_ai_tools.json");

#[tokio::test]
async fn openapi_schedule_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(SCHEDULE_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 4, "fixture covers the four schedule reads");
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
    assert_eq!(
      rust_item.as_object().expect("operations").len(),
      1,
      "{path}"
    );
  }
  // No preset operations are documented, exactly as Bun.
  assert!(!rust_paths.contains_key("/api/schedule/presets"));
  assert!(!rust_paths.contains_key("/api/schedule/presets/apply"));
  assert!(!rust_paths.contains_key("/api/schedule/presets/{id}"));

  let rust_order: Vec<&str> = rust_paths
    .keys()
    .filter(|path| bun_paths.contains_key(path.as_str()))
    .map(String::as_str)
    .collect();
  let bun_order: Vec<&str> = bun_paths.keys().map(String::as_str).collect();
  assert_eq!(
    rust_order, bun_order,
    "schedule path order must match Bun capture"
  );
}

#[tokio::test]
async fn ai_manifest_schedule_group_matches_phase0_capture() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES ('ai.tools', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![
          r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#
        ],
      )?;
      Ok(())
    })
    .await
    .expect("seed ai.tools");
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
        .is_some_and(|path| path.starts_with("/api/schedule"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(SCHEDULE_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(bun_tools.len(), 4, "ai-safe schedule reads");
  // Order-sensitive: derivation follows spec path order, which
  // follows the Phase 0 capture order for this group.
  assert_eq!(rust_tools, bun_tools);
  // Only GET reads are exposed: no schedule write is a tool.
  assert!(rust_tools.iter().all(|tool| tool["method"] == json!("GET")));
}
