use super::common::manifest::{
  assert_ai_tools_group, assert_openapi_group, ExpectedOperation, GroupManifestSpec,
};
use super::*;

const SETTINGS_SPEC: GroupManifestSpec = GroupManifestSpec {
  group_name: "settings",
  path_prefix: "/api/settings",
  expected_paths: &[
    "/api/settings/server",
    "/api/settings/desktop",
    "/api/settings/appearance",
    "/api/settings/ai-tools",
  ],
  operations: &[
    ExpectedOperation {
      operation_id: "getApiSettingsServer",
      method: "GET",
      path: "/api/settings/server",
      params: &[],
      request_body_content_type: None,
      response_statuses: &["200"],
    },
    ExpectedOperation {
      operation_id: "getApiSettingsDesktop",
      method: "GET",
      path: "/api/settings/desktop",
      params: &[],
      request_body_content_type: None,
      response_statuses: &["200"],
    },
    ExpectedOperation {
      operation_id: "getApiSettingsAppearance",
      method: "GET",
      path: "/api/settings/appearance",
      params: &[],
      request_body_content_type: None,
      response_statuses: &["200"],
    },
    ExpectedOperation {
      operation_id: "getApiSettingsAiTools",
      method: "GET",
      path: "/api/settings/ai-tools",
      params: &[],
      request_body_content_type: None,
      response_statuses: &["200"],
    },
  ],
  absent_paths: &[],
  absent_methods: &[
    ("/api/settings/server", "put"),
    ("/api/settings/desktop", "put"),
    ("/api/settings/appearance", "put"),
    ("/api/settings/ai-tools", "put"),
  ],
};

#[tokio::test]
async fn openapi_settings_paths_and_exclusions_match_contract() {
  let fx = make_fixture();
  assert_openapi_group(&fx.router, &SETTINGS_SPEC).await;
}

#[tokio::test]
async fn ai_manifest_settings_group_matches_contract() {
  let fx = make_fixture();
  assert_ai_tools_group(&fx.router, &fx.worker, &SETTINGS_SPEC).await;
}
