use super::common::manifest::{
  assert_ai_tools_group, assert_openapi_group, ExpectedOperation, ExpectedRequestBody,
  GroupManifestSpec,
};
use super::*;

// ---------------------------------------------------------------------------
// OpenAPI + AI manifest contract (import group)
// ---------------------------------------------------------------------------

const IMPORT_SPEC: GroupManifestSpec = GroupManifestSpec {
  group_name: "import",
  path_prefix: "/api/import",
  expected_paths: &["/api/import"],
  operations: &[ExpectedOperation {
    operation_id: "postApiImport",
    method: "POST",
    path: "/api/import",
    summary: "Import a file into a page",
    params: &[],
    request_body: Some(ExpectedRequestBody {
      content_type: "multipart/form-data",
      required: true,
      properties: &["file", "title", "parentId", "source", "icon", "color"],
      required_properties: &["file"],
    }),
    response_statuses: &["201", "415"],
  }],
  absent_paths: &[
    "/api/import/preview",
    "/api/import/preview/{id}",
    "/api/import/confirm",
    "/api/import/file-note-revision",
  ],
  absent_methods: &[("/api/import", "get"), ("/api/import", "delete")],
};

#[tokio::test]
async fn import_openapi_and_manifest_match_contract() {
  let fx = make_fixture();
  assert_openapi_group(&fx.router, &IMPORT_SPEC).await;
  assert_ai_tools_group(&fx.router, &fx.worker, &IMPORT_SPEC).await;
}
