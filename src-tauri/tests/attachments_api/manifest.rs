use super::*;

// ---------------------------------------------------------------------------
// Phase 7 upload + markdown routes are mounted
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_markdown_and_import_routes_are_mounted() {
  let fx = make_fixture();

  // Upload: a non-multipart body has no file field, exactly as Hono's
  // parseBody returns {} for it (no content-type check on this route).
  let res = send(&fx.router, Method::POST, "/api/attachments").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "No file provided", "code": "invalid_request"})
  );

  // Markdown: unknown id is 404.
  let res = get(&fx.router, "/api/attachments/missing/markdown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // Markdown: a legacy binary Office row is view-only (no parser needed).
  seed_attachment(
    &fx.worker,
    "legacy1",
    "application/msword",
    "document",
    Some(""),
    Some("old.doc"),
    Some(b"legacy-bytes"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/legacy1/markdown").await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "Legacy Office files are view-only; save as a modern format to convert them.",
      "code": "legacy_view_only",
      "format": "doc"
    })
  );

  // Markdown: signature-less text converts in-process (no worker needed).
  seed_attachment(
    &fx.worker,
    "txt1",
    "text/markdown",
    "document",
    Some("hi"),
    Some("n.md"),
    Some(b"# hello"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/txt1/markdown").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body["markdown"], json!("# hello"));
  assert_eq!(body["truncated"], json!(false));
  assert_eq!(body["images"], json!([]));
  assert_eq!(body["warnings"], json!([]));

  // Import: the multipart media-type check runs before parsing.
  let res = send(&fx.router, Method::POST, "/api/import").await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
  );
}

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest parity (attachments group)
// ---------------------------------------------------------------------------

const ATTACHMENTS_OPENAPI_FIXTURE: &str =
  include_str!("../fixtures/phase0_attachments_openapi.json");

const ATTACHMENTS_TOOLS_FIXTURE: &str =
  include_str!("../fixtures/phase0_attachments_ai_tools.json");

#[tokio::test]
async fn openapi_attachment_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(ATTACHMENTS_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(
    bun_paths.len(),
    4,
    "fixture covers every documented attachment path"
  );
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
  }
}

#[tokio::test]
async fn ai_manifest_attachments_group_matches_phase0_capture() {
  let fx = make_fixture();
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));

  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/attachments"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(ATTACHMENTS_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools: Vec<Value> = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(
    bun_tools.len(),
    5,
    "every documented ai-safe attachment operation"
  );

  // Tool equality is set-based within a path because utoipa emits
  // get before post while the capture lists post first; path order is
  // asserted separately and must match the capture.
  let key = |tool: &Value| {
    (
      tool["path"].as_str().unwrap_or("").to_string(),
      tool["method"].as_str().unwrap_or("").to_string(),
    )
  };
  let mut rust_sorted = rust_tools.clone();
  rust_sorted.sort_by_key(key);
  let mut bun_sorted = bun_tools.clone();
  bun_sorted.sort_by_key(key);
  assert_eq!(rust_sorted, bun_sorted);

  let unique_paths = |tools: &[Value]| {
    let mut paths: Vec<String> = Vec::new();
    for tool in tools {
      let path = tool["path"].as_str().unwrap_or("").to_string();
      if paths.last() != Some(&path) {
        paths.push(path);
      }
    }
    paths
  };
  assert_eq!(unique_paths(&rust_tools), unique_paths(&bun_tools));
  assert!(unique_paths(&rust_tools).contains(&"/api/attachments/{id}/markdown".to_string()));
}
