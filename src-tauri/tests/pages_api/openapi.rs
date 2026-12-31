use super::common::manifest::{
  assert_ai_tools_group, assert_openapi_group, ExpectedOperation, ExpectedParam, GroupManifestSpec,
  PATH_ID_PARAM, PATH_INDEX_PARAM,
};
use super::*;

const PAGES_LIST_PARAMS: &[ExpectedParam] = &[
  ExpectedParam {
    name: "q",
    location: "query",
    required: false,
    schema_type: "string",
  },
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
  ExpectedParam {
    name: "template",
    location: "query",
    required: false,
    schema_type: "string",
  },
  ExpectedParam {
    name: "snippet",
    location: "query",
    required: false,
    schema_type: "string",
  },
];

const PAGES_SPEC: GroupManifestSpec = GroupManifestSpec {
  group_name: "pages",
  path_prefix: "/api/pages",
  expected_paths: &[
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
  ],
  operations: &[
    ExpectedOperation {
      operation_id: "getApiPages",
      method: "GET",
      path: "/api/pages",
      params: PAGES_LIST_PARAMS,
      request_body_content_type: None,
      response_statuses: &["200", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiPages",
      method: "POST",
      path: "/api/pages",
      params: &[],
      request_body_content_type: Some("application/json"),
      response_statuses: &["201", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesBatch",
      method: "POST",
      path: "/api/pages/batch",
      params: &[],
      request_body_content_type: Some("application/json"),
      response_statuses: &["201", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesBatchDelete",
      method: "POST",
      path: "/api/pages/batch-delete",
      params: &[],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesBatchMove",
      method: "POST",
      path: "/api/pages/batch-move",
      params: &[],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400", "404"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesBatchRestore",
      method: "POST",
      path: "/api/pages/batch-restore",
      params: &[],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400", "410"],
    },
    ExpectedOperation {
      operation_id: "getApiPagesById",
      method: "GET",
      path: "/api/pages/{id}",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "deleteApiPagesById",
      method: "DELETE",
      path: "/api/pages/{id}",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "patchApiPagesById",
      method: "PATCH",
      path: "/api/pages/{id}",
      params: &[PATH_ID_PARAM],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400"],
    },
    ExpectedOperation {
      operation_id: "getApiPagesByIdAttachments",
      method: "GET",
      path: "/api/pages/{id}/attachments",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "404"],
    },
    ExpectedOperation {
      operation_id: "getApiPagesByIdDiagrams",
      method: "GET",
      path: "/api/pages/{id}/diagrams",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "404", "422"],
    },
    ExpectedOperation {
      operation_id: "getApiPagesByIdDiagramsByIndex",
      method: "GET",
      path: "/api/pages/{id}/diagrams/{index}",
      params: &[PATH_ID_PARAM, PATH_INDEX_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "400", "404", "422"],
    },
    ExpectedOperation {
      operation_id: "patchApiPagesByIdDiagramsByIndex",
      method: "PATCH",
      path: "/api/pages/{id}/diagrams/{index}",
      params: &[
        PATH_ID_PARAM,
        ExpectedParam {
          name: "index",
          location: "path",
          required: true,
          schema_type: "integer",
        },
      ],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400", "404", "409", "422"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesByIdConvert",
      method: "POST",
      path: "/api/pages/{id}/convert",
      params: &[PATH_ID_PARAM],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400", "404", "409"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesByIdMove",
      method: "POST",
      path: "/api/pages/{id}/move",
      params: &[PATH_ID_PARAM],
      request_body_content_type: Some("application/json"),
      response_statuses: &["200", "400"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesByIdDuplicate",
      method: "POST",
      path: "/api/pages/{id}/duplicate",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["201", "404"],
    },
    ExpectedOperation {
      operation_id: "postApiPagesByIdRestore",
      method: "POST",
      path: "/api/pages/{id}/restore",
      params: &[PATH_ID_PARAM],
      request_body_content_type: None,
      response_statuses: &["200", "404"],
    },
  ],
  absent_paths: &[
    "/health",
    "/api/pages/tree",
    "/api/pages/trash",
    "/api/pages/{id}/backlinks",
    "/api/pages/{id}/links",
    "/api/pages/{id}/revisions",
    "/api/pages/{id}/revisions/{revId}/restore",
    "/api/pages/{id}/permanent",
    "/api/recovery/operations",
  ],
  absent_methods: &[],
};

#[tokio::test]
async fn openapi_pages_paths_and_exclusions_match_contract() {
  let fx = make_fixture();
  assert_openapi_group(&fx.router, &PAGES_SPEC).await;
}

#[tokio::test]
async fn ai_manifest_pages_group_matches_contract() {
  let fx = make_fixture();
  assert_ai_tools_group(&fx.router, &fx.worker, &PAGES_SPEC).await;
}
