//! Shared OpenAPI and `/api/ai/tools` contract assertion helper used across all
//! 5 API group suites (`pages`, `attachments`, `import`, `schedule`, `settings`).

#![allow(dead_code)]

use super::get;
use axum::http::StatusCode;
use rtwiki_lib::core::db::DbWorker;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Total documented paths in `/openapi.json` across all 5 groups
/// (pages 13 + attachments 4 + import 1 + schedule 4 + settings 4).
pub(crate) const TOTAL_DOCUMENTED_OPENAPI_PATHS: usize = 26;

/// Expected parameter metadata on an OpenAPI operation and derived AI tool.
pub(crate) struct ExpectedParam {
  pub(crate) name: &'static str,
  pub(crate) location: &'static str,
  pub(crate) required: bool,
  pub(crate) schema_type: &'static str,
}

/// Expected request-body contract on an OpenAPI operation and derived AI tool.
pub(crate) struct ExpectedRequestBody {
  pub(crate) content_type: &'static str,
  pub(crate) required: bool,
  pub(crate) properties: &'static [&'static str],
  pub(crate) required_properties: &'static [&'static str],
}

/// Expected OpenAPI + AI-tool operation specification.
pub(crate) struct ExpectedOperation {
  pub(crate) operation_id: &'static str,
  pub(crate) method: &'static str,
  pub(crate) path: &'static str,
  pub(crate) summary: &'static str,
  pub(crate) params: &'static [ExpectedParam],
  pub(crate) request_body: Option<ExpectedRequestBody>,
  pub(crate) response_statuses: &'static [&'static str],
}

/// Declarative OpenAPI + AI-tools contract for one API group prefix.
pub(crate) struct GroupManifestSpec {
  pub(crate) group_name: &'static str,
  pub(crate) path_prefix: &'static str,
  pub(crate) expected_paths: &'static [&'static str],
  pub(crate) operations: &'static [ExpectedOperation],
  pub(crate) absent_paths: &'static [&'static str],
  pub(crate) absent_methods: &'static [(&'static str, &'static str)],
}

pub(crate) const PATH_ID_PARAM: ExpectedParam = ExpectedParam {
  name: "id",
  location: "path",
  required: true,
  schema_type: "string",
};

pub(crate) const PATH_INDEX_PARAM: ExpectedParam = ExpectedParam {
  name: "index",
  location: "path",
  required: true,
  schema_type: "string",
};

fn path_matches_prefix(path: &str, prefix: &str) -> bool {
  path == prefix
    || path
      .strip_prefix(prefix)
      .is_some_and(|rest| rest.starts_with('/'))
}

async fn seed_ai_tools_setting(worker: &DbWorker, value: &str) {
  let owned = value.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES ('ai.tools', ?1) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![owned],
      )?;
      Ok(())
    })
    .await
    .expect("seed ai.tools setting");
}

fn build_ai_tools_config(enabled: bool, disabled_group: Option<&str>) -> String {
  let group_flag = |name: &str| disabled_group != Some(name);
  json!({
    "enabled": enabled,
    "groups": {
      "pages": group_flag("pages"),
      "attachments": group_flag("attachments"),
      "schedule": group_flag("schedule"),
      "settings": group_flag("settings"),
      "import": group_flag("import"),
    }
  })
  .to_string()
}

fn assert_request_body(
  context: &str,
  request_body: Option<&Value>,
  expected: Option<&ExpectedRequestBody>,
) {
  match expected {
    Some(body) => {
      let rb = request_body
        .filter(|v| !v.is_null())
        .unwrap_or_else(|| panic!("{context} must declare a requestBody"));
      assert_eq!(
        rb["required"],
        json!(body.required),
        "{context} requestBody.required mismatch"
      );
      let content = rb["content"]
        .as_object()
        .unwrap_or_else(|| panic!("{context} requestBody.content must be an object"));
      let actual_cts: BTreeSet<&str> = content.keys().map(String::as_str).collect();
      let expected_cts: BTreeSet<&str> = [body.content_type].into_iter().collect();
      assert_eq!(
        actual_cts, expected_cts,
        "{context} requestBody content types mismatch"
      );
      let schema = &content[body.content_type]["schema"];
      assert_eq!(
        schema["type"],
        json!("object"),
        "{context} requestBody schema must have type=object, got {schema}"
      );
      let props = schema["properties"].as_object().unwrap_or_else(|| {
        panic!("{context} requestBody schema must declare properties object, got {schema}")
      });
      let actual_props: BTreeSet<&str> = props.keys().map(String::as_str).collect();
      let expected_props: BTreeSet<&str> = body.properties.iter().copied().collect();
      assert_eq!(
        actual_props, expected_props,
        "{context} requestBody schema properties mismatch"
      );
      for (prop_name, prop_schema) in props {
        assert!(
          prop_schema.get("type").is_some()
            || prop_schema.get("anyOf").is_some()
            || prop_schema.get("oneOf").is_some(),
          "{context} requestBody property `{prop_name}` must declare a schema type, got {prop_schema}"
        );
      }
      let actual_req: BTreeSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| {
          arr
            .iter()
            .map(|v| v.as_str().expect("required property name string"))
            .collect()
        })
        .unwrap_or_default();
      let expected_req: BTreeSet<&str> = body.required_properties.iter().copied().collect();
      assert_eq!(
        actual_req, expected_req,
        "{context} requestBody schema required properties mismatch"
      );
    }
    None => {
      assert!(
        request_body.is_none_or(Value::is_null),
        "{context} must not declare a requestBody"
      );
    }
  }
}

/// Asserts that `/openapi.json` matches `spec` for the group's path prefix,
/// operations, parameters, request bodies, response statuses, and exclusions.
pub(crate) async fn assert_openapi_group(router: &axum::Router, spec: &GroupManifestSpec) {
  let res = get(router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let doc = res.json();
  let rust_paths = doc["paths"].as_object().expect("paths object");

  assert_eq!(
    rust_paths.len(),
    TOTAL_DOCUMENTED_OPENAPI_PATHS,
    "total documented OpenAPI paths across all 5 groups"
  );
  assert_eq!(
    doc.get("components"),
    Some(&json!({})),
    "top-level components must stay empty"
  );

  let group_paths: Vec<&str> = rust_paths
    .keys()
    .filter(|path| path_matches_prefix(path, spec.path_prefix))
    .map(String::as_str)
    .collect();
  assert_eq!(
    group_paths, spec.expected_paths,
    "documented {}* paths and order must match contract",
    spec.path_prefix
  );

  // Verify exact method set per documented path so undocumented write methods
  // never leak onto documented paths.
  for &path in spec.expected_paths {
    let item = rust_paths[path]
      .as_object()
      .unwrap_or_else(|| panic!("path item for {path} must be an object"));
    let actual_methods: BTreeSet<&str> = item.keys().map(String::as_str).collect();
    let expected_methods: BTreeSet<String> = spec
      .operations
      .iter()
      .filter(|op| op.path == path)
      .map(|op| op.method.to_ascii_lowercase())
      .collect();
    let expected_refs: BTreeSet<&str> = expected_methods.iter().map(String::as_str).collect();
    assert_eq!(
      actual_methods, expected_refs,
      "documented HTTP methods mismatch for {path}"
    );
  }

  for expected in spec.operations {
    let method_lower = expected.method.to_ascii_lowercase();
    let op = &rust_paths[expected.path][&method_lower];

    assert_eq!(
      op["operationId"],
      json!(expected.operation_id),
      "operationId mismatch for {} {}",
      expected.method,
      expected.path
    );
    let tags = op["tags"].as_array().expect("operation tags array");
    assert!(
      tags.contains(&json!("ai-safe")),
      "{} {} must be tagged ai-safe",
      expected.method,
      expected.path
    );

    assert_eq!(
      op["summary"].as_str(),
      Some(expected.summary),
      "{} {} summary mismatch",
      expected.method,
      expected.path
    );

    let responses = op["responses"].as_object().unwrap_or_else(|| {
      panic!(
        "{} {} must declare responses object",
        expected.method, expected.path
      )
    });
    let actual_statuses: BTreeSet<&str> = responses.keys().map(String::as_str).collect();
    let expected_statuses: BTreeSet<&str> = expected.response_statuses.iter().copied().collect();
    assert_eq!(
      actual_statuses, expected_statuses,
      "response status keys mismatch for {} {}",
      expected.method, expected.path
    );
    for (status, response) in responses {
      let desc = response["description"].as_str().unwrap_or("");
      assert!(
        !desc.trim().is_empty(),
        "{} {} response `{status}` must declare a non-empty description",
        expected.method,
        expected.path
      );
    }

    if expected.params.is_empty() {
      assert!(
        op.get("parameters")
          .is_none_or(|v| { v.is_null() || v.as_array().is_some_and(Vec::is_empty) }),
        "{} {} must not declare unexpected parameters",
        expected.method,
        expected.path
      );
    } else {
      let params = op["parameters"].as_array().unwrap_or_else(|| {
        panic!(
          "{} {} must declare parameters array",
          expected.method, expected.path
        )
      });
      assert_eq!(
        params.len(),
        expected.params.len(),
        "parameter count mismatch for {} {}",
        expected.method,
        expected.path
      );
      for (actual, param) in params.iter().zip(expected.params.iter()) {
        assert!(
          actual["name"] == json!(param.name)
            && actual["in"] == json!(param.location)
            && actual["required"] == json!(param.required)
            && actual["schema"]["type"] == json!(param.schema_type),
          "{} {} parameter mismatch: expected {} `{}` (required={}, type={}), got {actual}",
          expected.method,
          expected.path,
          param.location,
          param.name,
          param.required,
          param.schema_type
        );
      }
    }

    assert_request_body(
      &format!("{} {}", expected.method, expected.path),
      op.get("requestBody"),
      expected.request_body.as_ref(),
    );
  }

  for &absent in spec.absent_paths {
    assert!(
      !rust_paths.contains_key(absent),
      "internal/destructive path {absent} must stay out of /openapi.json"
    );
  }
  for &(path, method) in spec.absent_methods {
    if let Some(item) = rust_paths.get(path) {
      assert!(
        item.get(method).is_none(),
        "undocumented method {} {path} must stay out of /openapi.json",
        method.to_ascii_uppercase()
      );
    }
  }
}

/// Asserts `/api/ai/tools` default-disabled state, enabled group tool shape &
/// path order, per-group toggle (`groups.<name>: false`), and global kill-switch
/// (`enabled: false`).
pub(crate) async fn assert_ai_tools_group(
  router: &axum::Router,
  worker: &DbWorker,
  spec: &GroupManifestSpec,
) {
  // Default settings: AI tools disabled, empty list.
  let res = get(router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  let default_body = res.json();
  assert_eq!(default_body["enabled"], json!(false));
  assert_eq!(default_body["tools"], json!([]));

  // All groups enabled.
  seed_ai_tools_setting(worker, &build_ai_tools_config(true, None)).await;
  let res = get(router, "/api/ai/tools").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = res.json();
  assert_eq!(body["enabled"], json!(true));

  let all_tools = body["tools"].as_array().expect("tools array");
  for &absent in spec.absent_paths {
    assert!(
      all_tools.iter().all(|t| t["path"].as_str() != Some(absent)),
      "internal/destructive path {absent} must stay out of /api/ai/tools"
    );
  }

  let group_tools: Vec<&Value> = all_tools
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path_matches_prefix(path, spec.path_prefix))
    })
    .collect();
  assert_eq!(
    group_tools.len(),
    spec.operations.len(),
    "expected {} ai-safe tools in group `{}`",
    spec.operations.len(),
    spec.group_name
  );

  // Deduplicated consecutive path order must match OpenAPI path order.
  let mut unique_paths: Vec<&str> = Vec::new();
  for tool in &group_tools {
    let path = tool["path"].as_str().expect("tool path");
    if unique_paths.last().copied() != Some(path) {
      unique_paths.push(path);
    }
  }
  assert_eq!(
    unique_paths, spec.expected_paths,
    "AI tool path order mismatch for group `{}`",
    spec.group_name
  );

  let actual_triples: Vec<(&str, &str, &str)> = group_tools
    .iter()
    .map(|t| {
      (
        t["name"].as_str().expect("name"),
        t["method"].as_str().expect("method"),
        t["path"].as_str().expect("path"),
      )
    })
    .collect();
  let expected_triples: Vec<(&str, &str, &str)> = spec
    .operations
    .iter()
    .map(|op| (op.operation_id, op.method, op.path))
    .collect();
  assert_eq!(
    actual_triples, expected_triples,
    "AI tool operation order and set mismatch for group `{}`",
    spec.group_name
  );

  let expected_tool_keys: BTreeSet<&str> = [
    "name",
    "description",
    "method",
    "path",
    "parameters",
    "requestBody",
  ]
  .into_iter()
  .collect();
  for tool in &group_tools {
    let obj = tool.as_object().expect("tool object");
    let actual_keys: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(
      actual_keys, expected_tool_keys,
      "unexpected keys on {tool:?}"
    );

    let name = tool["name"].as_str().expect("name");
    let method = tool["method"].as_str().expect("method");
    let path = tool["path"].as_str().expect("path");
    let description = tool["description"].as_str().expect("description");
    let expected = spec
      .operations
      .iter()
      .find(|op| op.operation_id == name)
      .unwrap_or_else(|| panic!("unexpected tool {name}"));
    assert_eq!(
      description, expected.summary,
      "AI tool {method} {path} description mismatch"
    );
    let params = tool["parameters"].as_array().expect("parameters array");
    assert_eq!(
      params.len(),
      expected.params.len(),
      "AI tool {method} {path} parameter count mismatch"
    );
    for (actual, param) in params.iter().zip(expected.params.iter()) {
      assert!(
        actual["name"] == json!(param.name)
          && actual["in"] == json!(param.location)
          && actual["required"] == json!(param.required)
          && actual["schema"]["type"] == json!(param.schema_type),
        "AI tool {method} {path} param mismatch: expected {} `{}` (required={}, type={}), got {actual}",
        param.location,
        param.name,
        param.required,
        param.schema_type
      );
    }
    assert_request_body(
      &format!("AI tool {method} {path}"),
      tool.get("requestBody"),
      expected.request_body.as_ref(),
    );
  }

  // Group toggle off: no tools from this group survive filtering.
  seed_ai_tools_setting(worker, &build_ai_tools_config(true, Some(spec.group_name))).await;
  let res = get(router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  let group_off = res.json();
  assert_eq!(group_off["enabled"], json!(true));
  assert_eq!(group_off["groups"][spec.group_name], json!(false));
  assert!(
    group_off["tools"]
      .as_array()
      .expect("tools")
      .iter()
      .all(|tool| {
        !tool["path"]
          .as_str()
          .is_some_and(|p| path_matches_prefix(p, spec.path_prefix))
      }),
    "disabling group `{}` must hide all {}* tools",
    spec.group_name,
    spec.path_prefix
  );

  // Global kill-switch off: empty tools regardless of enabled groups.
  seed_ai_tools_setting(worker, &build_ai_tools_config(false, None)).await;
  let res = get(router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  let disabled = res.json();
  assert_eq!(disabled["enabled"], json!(false));
  assert_eq!(disabled["tools"], json!([]));
}
