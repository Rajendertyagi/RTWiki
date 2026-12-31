use super::*;
use std::collections::BTreeMap;

#[tokio::test]
async fn manifest_includes_diagram_tools_and_excludes_internal_routes() {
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
  assert_eq!(rust_tools.len(), 17, "pages group exposes 17 ai-safe tools");

  let by_name: BTreeMap<String, Value> = rust_tools
    .iter()
    .map(|tool| {
      (
        tool["name"].as_str().expect("tool name").to_string(),
        tool.clone(),
      )
    })
    .collect();

  // The three diagram tools and page-attachments read are present with expected methods/paths.
  assert_eq!(
    by_name["getApiPagesByIdDiagrams"]["path"],
    json!("/api/pages/{id}/diagrams")
  );
  assert_eq!(by_name["getApiPagesByIdDiagrams"]["method"], json!("GET"));
  assert_eq!(
    by_name["getApiPagesByIdDiagramsByIndex"]["path"],
    json!("/api/pages/{id}/diagrams/{index}")
  );
  assert_eq!(
    by_name["getApiPagesByIdDiagramsByIndex"]["method"],
    json!("GET")
  );
  assert_eq!(
    by_name["patchApiPagesByIdDiagramsByIndex"]["path"],
    json!("/api/pages/{id}/diagrams/{index}")
  );
  assert_eq!(
    by_name["patchApiPagesByIdDiagramsByIndex"]["method"],
    json!("PATCH")
  );
  assert_eq!(
    by_name["getApiPagesByIdAttachments"]["path"],
    json!("/api/pages/{id}/attachments")
  );
  assert_eq!(
    by_name["getApiPagesByIdAttachments"]["method"],
    json!("GET")
  );

  // Field-level contract checks for diagram and page-attachment AI tools.
  for name in [
    "getApiPagesByIdDiagrams",
    "getApiPagesByIdDiagramsByIndex",
    "patchApiPagesByIdDiagramsByIndex",
    "getApiPagesByIdAttachments",
  ] {
    let tool = &by_name[name];
    let description = tool["description"].as_str().expect("description");
    assert!(
      !description.trim().is_empty(),
      "{name} description must be non-empty"
    );
    let params = tool["parameters"].as_array().expect("parameters array");
    assert!(
      params.iter().any(|p| {
        p["name"] == json!("id") && p["in"] == json!("path") && p["required"] == json!(true)
      }),
      "{name} must expose required path param `id`"
    );
  }
  for name in [
    "getApiPagesByIdDiagramsByIndex",
    "patchApiPagesByIdDiagramsByIndex",
  ] {
    let params = by_name[name]["parameters"]
      .as_array()
      .expect("parameters array");
    assert!(
      params.iter().any(|p| {
        p["name"] == json!("index") && p["in"] == json!("path") && p["required"] == json!(true)
      }),
      "{name} must expose required path param `index`"
    );
  }
  assert!(by_name["getApiPagesByIdDiagrams"]["requestBody"].is_null());
  assert!(by_name["getApiPagesByIdDiagramsByIndex"]["requestBody"].is_null());
  assert!(by_name["getApiPagesByIdAttachments"]["requestBody"].is_null());
  assert!(
    by_name["patchApiPagesByIdDiagramsByIndex"]["requestBody"]["content"]["application/json"]
      ["schema"]
      .is_object(),
    "patchApiPagesByIdDiagramsByIndex must declare JSON requestBody schema"
  );
  // Internal tree endpoint stays excluded from AI tools.
  assert!(rust_tools
    .iter()
    .all(|t| t["path"].as_str() != Some("/api/pages/tree")));
}

#[tokio::test]
async fn attachments_route_mounted_since_phase_5() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  let res = get(&fx.router, &format!("/api/pages/{page_id}/attachments")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"attachments": [], "total": 0}));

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
