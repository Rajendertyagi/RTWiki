use super::*;

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity (import group)
// ---------------------------------------------------------------------------

const IMPORT_OPENAPI_FIXTURE: &str = include_str!("../fixtures/phase0_import_openapi.json");

const IMPORT_TOOLS_FIXTURE: &str = include_str!("../fixtures/phase0_import_ai_tools.json");

#[tokio::test]
async fn import_openapi_and_manifest_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = res.json();
  let fixture: Value = serde_json::from_str(IMPORT_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_item = &fixture["paths"]["/api/import"];
  let rust_item = spec["paths"]
    .get("/api/import")
    .unwrap_or_else(|| panic!("Rust spec must contain /api/import: {}", spec["paths"]));
  assert_eq!(rust_item, bun_item, "POST /api/import operation mismatch");

  // Manifest: the import group holds exactly postApiImport.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  let tools_fixture: Value = serde_json::from_str(IMPORT_TOOLS_FIXTURE).expect("tools fixture");
  let expected = tools_fixture["tools"].as_array().expect("tools").clone();
  assert_eq!(expected.len(), 1);
  // Default settings disable AI tools; enable every group through the DB.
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
    .expect("seed settings");
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = res.json();
  let actual: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| tool["path"] == json!("/api/import"))
    .cloned()
    .collect();
  assert_eq!(actual, expected);
}
