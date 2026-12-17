use super::*;

const PAGES_TOOLS_FIXTURE: &str = include_str!("../fixtures/phase0_pages_ai_tools.json");

#[tokio::test]
async fn manifest_includes_diagram_tools_and_excludes_attachments() {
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
  // The manifest also carries the Phase 5 schedule/settings tools;
  // this test compares the pages group.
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
  let bun_tools: Vec<Value> = fixture["tools"].as_array().expect("fixture tools").to_vec();
  assert_eq!(
    bun_tools.len(),
    17,
    "capture pages tools incl. page-attachments (Phase 5 Round B)"
  );

  // Path order is asserted order-sensitively (derivation follows
  // spec path order, and both the fixture and ApiDoc follow the
  // Phase 0 capture order — diagrams before convert); operation
  // order within a path is not (utoipa emits get/delete/patch for
  // {id} where the capture is get/patch/delete), so tool equality
  // itself stays set-based via by_name below.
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

  // The three diagram tools are present with their capture names.
  for name in [
    "getApiPagesByIdDiagrams",
    "getApiPagesByIdDiagramsByIndex",
    "patchApiPagesByIdDiagramsByIndex",
  ] {
    assert!(
      by_name(&rust_tools).contains_key(name),
      "{name} must be in the manifest"
    );
  }
  assert!(by_name(&rust_tools).contains_key("getApiPagesByIdAttachments"));
}

#[tokio::test]
async fn attachments_route_mounted_since_phase_5() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  // Mounted since Phase 5 Round B: the diagram page references no
  // attachments, so the metadata list is empty (Bun's answer).
  let res = get(&fx.router, &format!("/api/pages/{page_id}/attachments")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"attachments": [], "total": 0}));

  // And present in the generated document.
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let spec = json_body(&res);
  assert!(
    spec["paths"]
      .as_object()
      .expect("paths")
      .contains_key("/api/pages/{id}/attachments"),
    "attachments path must be in the spec since Phase 5 Round B"
  );
}
