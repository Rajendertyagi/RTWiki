use super::*;
use std::collections::BTreeSet;

/// Canonical documented `/api/pages*` paths in preserved OpenAPI spec order.
const EXPECTED_PAGES_PATHS: &[&str] = &[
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
];

/// Expected `(operationId, method, path)` tuples for the `pages` AI tool group.
const EXPECTED_PAGES_TOOLS: &[(&str, &str, &str)] = &[
  ("getApiPages", "GET", "/api/pages"),
  ("postApiPages", "POST", "/api/pages"),
  ("postApiPagesBatch", "POST", "/api/pages/batch"),
  ("postApiPagesBatchDelete", "POST", "/api/pages/batch-delete"),
  ("postApiPagesBatchMove", "POST", "/api/pages/batch-move"),
  (
    "postApiPagesBatchRestore",
    "POST",
    "/api/pages/batch-restore",
  ),
  ("getApiPagesById", "GET", "/api/pages/{id}"),
  ("patchApiPagesById", "PATCH", "/api/pages/{id}"),
  ("deleteApiPagesById", "DELETE", "/api/pages/{id}"),
  (
    "getApiPagesByIdAttachments",
    "GET",
    "/api/pages/{id}/attachments",
  ),
  ("getApiPagesByIdDiagrams", "GET", "/api/pages/{id}/diagrams"),
  (
    "getApiPagesByIdDiagramsByIndex",
    "GET",
    "/api/pages/{id}/diagrams/{index}",
  ),
  (
    "patchApiPagesByIdDiagramsByIndex",
    "PATCH",
    "/api/pages/{id}/diagrams/{index}",
  ),
  ("postApiPagesByIdConvert", "POST", "/api/pages/{id}/convert"),
  ("postApiPagesByIdMove", "POST", "/api/pages/{id}/move"),
  (
    "postApiPagesByIdDuplicate",
    "POST",
    "/api/pages/{id}/duplicate",
  ),
  ("postApiPagesByIdRestore", "POST", "/api/pages/{id}/restore"),
];

#[tokio::test]
async fn openapi_pages_paths_and_exclusions_match_contract() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  assert_eq!(
    rust_paths.len(),
    26,
    "pages + import + schedule + attachments + settings paths"
  );

  let rust_pages_paths: Vec<&str> = rust_paths
    .keys()
    .filter(|path| path.starts_with("/api/pages"))
    .map(String::as_str)
    .collect();
  assert_eq!(
    rust_pages_paths, EXPECTED_PAGES_PATHS,
    "documented /api/pages* paths and order must match contract"
  );

  // Every expected operation is present with `ai-safe` tag and matching operationId.
  for &(op_id, method, path) in EXPECTED_PAGES_TOOLS {
    let method_lower = method.to_ascii_lowercase();
    let op = &rust_paths[path][&method_lower];
    assert_eq!(
      op["operationId"],
      json!(op_id),
      "operationId mismatch for {method} {path}"
    );
    let tags = op["tags"].as_array().expect("tags");
    assert!(
      tags.contains(&json!("ai-safe")),
      "{method} {path} must be tagged ai-safe"
    );
  }

  // Top-level `components` stays `{}`.
  assert_eq!(spec.get("components"), Some(&json!({})));

  // Internal, undocumented, and /health paths stay out of `/openapi.json`.
  for absent in [
    "/health",
    "/api/pages/tree",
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
async fn ai_manifest_pages_group_matches_contract() {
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
  assert_eq!(
    rust_tools.len(),
    EXPECTED_PAGES_TOOLS.len(),
    "expected 17 ai-safe pages tools"
  );

  // Path sequence follows preserved OpenAPI path order; internal `/api/pages/tree` never leaks.
  let rust_tool_paths: Vec<&str> = rust_tools
    .iter()
    .map(|t| t["path"].as_str().expect("tool path"))
    .collect();
  let expected_tool_paths: Vec<&str> = EXPECTED_PAGES_TOOLS.iter().map(|t| t.2).collect();
  assert_eq!(rust_tool_paths, expected_tool_paths);
  assert!(!rust_tool_paths.contains(&"/api/pages/tree"));

  let actual_triples: BTreeSet<(String, String, String)> = rust_tools
    .iter()
    .map(|t| {
      (
        t["name"].as_str().expect("name").to_string(),
        t["method"].as_str().expect("method").to_string(),
        t["path"].as_str().expect("path").to_string(),
      )
    })
    .collect();
  let expected_triples: BTreeSet<(String, String, String)> = EXPECTED_PAGES_TOOLS
    .iter()
    .map(|&(n, m, p)| (n.to_string(), m.to_string(), p.to_string()))
    .collect();
  assert_eq!(actual_triples, expected_triples);

  // Pages group off: no pages tools survive filtering.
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
