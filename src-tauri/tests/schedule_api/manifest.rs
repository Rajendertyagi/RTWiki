use super::common::manifest::{
  assert_ai_tools_group, assert_openapi_group, ExpectedOperation, GroupManifestSpec, PATH_ID_PARAM,
};
use super::*;

const SCHEDULE_SPEC: GroupManifestSpec = GroupManifestSpec {
  group_name: "schedule",
  path_prefix: "/api/schedule",
  expected_paths: &[
    "/api/schedule/entries",
    "/api/schedule/entries/{id}",
    "/api/schedule/reminders",
    "/api/schedule/reminders/{id}",
  ],
  operations: &[
    ExpectedOperation {
      operation_id: "getApiScheduleEntries",
      method: "GET",
      path: "/api/schedule/entries",
      summary: "List schedule entries",
      params: &[],
      request_body: None,
      response_statuses: &["200"],
    },
    ExpectedOperation {
      operation_id: "getApiScheduleEntriesById",
      method: "GET",
      path: "/api/schedule/entries/{id}",
      summary: "Get a schedule entry by id",
      params: &[PATH_ID_PARAM],
      request_body: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "getApiScheduleReminders",
      method: "GET",
      path: "/api/schedule/reminders",
      summary: "List reminders",
      params: &[],
      request_body: None,
      response_statuses: &["200"],
    },
    ExpectedOperation {
      operation_id: "getApiScheduleRemindersById",
      method: "GET",
      path: "/api/schedule/reminders/{id}",
      summary: "Get a reminder by id",
      params: &[PATH_ID_PARAM],
      request_body: None,
      response_statuses: &["200", "404"],
    },
  ],
  absent_paths: &[
    "/api/schedule/presets",
    "/api/schedule/presets/apply",
    "/api/schedule/presets/{id}",
  ],
  absent_methods: &[
    ("/api/schedule/entries", "post"),
    ("/api/schedule/entries/{id}", "patch"),
    ("/api/schedule/entries/{id}", "delete"),
    ("/api/schedule/reminders", "post"),
    ("/api/schedule/reminders/{id}", "patch"),
    ("/api/schedule/reminders/{id}", "delete"),
  ],
};

#[tokio::test]
async fn openapi_schedule_paths_and_exclusions_match_contract() {
  let fx = make_fixture();
  assert_openapi_group(&fx.router, &SCHEDULE_SPEC).await;
}

#[tokio::test]
async fn ai_manifest_schedule_group_matches_contract() {
  let fx = make_fixture();
  assert_ai_tools_group(&fx.router, &fx.worker, &SCHEDULE_SPEC).await;
}
