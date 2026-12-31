use super::common::manifest::{
  assert_ai_tools_group, assert_openapi_group, ExpectedOperation, ExpectedParam,
  ExpectedRequestBody, GroupManifestSpec, PATH_ID_PARAM,
};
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
// OpenAPI + AI manifest contract (attachments group)
// ---------------------------------------------------------------------------

const ATTACHMENTS_LIST_PARAMS: &[ExpectedParam] = &[
  ExpectedParam {
    name: "limit",
    location: "query",
    required: false,
    schema_type: "integer",
  },
  ExpectedParam {
    name: "offset",
    location: "query",
    required: false,
    schema_type: "integer",
  },
];

const ATTACHMENTS_SPEC: GroupManifestSpec = GroupManifestSpec {
  group_name: "attachments",
  path_prefix: "/api/attachments",
  expected_paths: &[
    "/api/attachments",
    "/api/attachments/{id}",
    "/api/attachments/{id}/text",
    "/api/attachments/{id}/markdown",
  ],
  operations: &[
    ExpectedOperation {
      operation_id: "getApiAttachments",
      method: "GET",
      path: "/api/attachments",
      summary: "List living attachments",
      params: ATTACHMENTS_LIST_PARAMS,
      request_body: None,
      response_statuses: &["200", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiAttachments",
      method: "POST",
      path: "/api/attachments",
      summary: "Upload an attachment",
      params: &[],
      request_body: Some(ExpectedRequestBody {
        content_type: "multipart/form-data",
        required: true,
        properties: &["file"],
        required_properties: &["file"],
      }),
      response_statuses: &["201", "415"],
    },
    ExpectedOperation {
      operation_id: "getApiAttachmentsById",
      method: "GET",
      path: "/api/attachments/{id}",
      summary: "Download an attachment by id",
      params: &[PATH_ID_PARAM],
      request_body: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "getApiAttachmentsByIdText",
      method: "GET",
      path: "/api/attachments/{id}/text",
      summary: "Read an attachment’s extracted text",
      params: &[PATH_ID_PARAM],
      request_body: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "getApiAttachmentsByIdMarkdown",
      method: "GET",
      path: "/api/attachments/{id}/markdown",
      summary: "Convert an attachment to Markdown",
      params: &[PATH_ID_PARAM],
      request_body: None,
      response_statuses: &["200", "404", "413", "415", "422"],
    },
  ],
  absent_paths: &[
    "/api/attachments/trash",
    "/api/attachments/{id}/view",
    "/api/attachments/{id}/restore",
    "/api/attachments/{id}/permanent",
  ],
  absent_methods: &[("/api/attachments/{id}", "delete")],
};

#[tokio::test]
async fn openapi_attachment_paths_and_exclusions_match_contract() {
  let fx = make_fixture();
  assert_openapi_group(&fx.router, &ATTACHMENTS_SPEC).await;
}

#[tokio::test]
async fn ai_manifest_attachments_group_matches_contract() {
  let fx = make_fixture();
  assert_ai_tools_group(&fx.router, &fx.worker, &ATTACHMENTS_SPEC).await;
}
