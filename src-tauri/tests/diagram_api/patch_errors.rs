use super::*;

#[tokio::test]
async fn patch_body_validation_messages() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");
  let path = patch_diagram_path(&page_id, "0");

  let cases: Vec<(Value, &str)> = vec![
    (json!({"source": "x"}), VERSION_REQUIRED),
    (json!({"version": 0, "source": "x"}), VERSION_REQUIRED),
    (json!({"version": 1.5, "source": "x"}), VERSION_REQUIRED),
    (json!({"version": "1", "source": "x"}), VERSION_REQUIRED),
    (json!({"version": null, "source": "x"}), VERSION_REQUIRED),
    (
      json!({"version": version}),
      "Invalid input: expected string, received undefined",
    ),
    (
      json!({"version": version, "source": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"version": version, "source": null}),
      "Invalid input: expected string, received null",
    ),
    (
      json!({"version": version, "source": "x".repeat(100_001)}),
      "Too big: expected string to have <=100000 characters",
    ),
    (
      json!({"version": version, "source": "x", "language": "bogus"}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    (
      json!({"version": version, "source": "x", "language": null}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    (
      json!({"version": version, "source": "x", "language": 5}),
      "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
    ),
    // Declaration order: version beats source beats language.
    (json!({"source": 5, "language": "bogus"}), VERSION_REQUIRED),
    (
      json!({"version": version, "source": 5, "language": "bogus"}),
      "Invalid input: expected string, received number",
    ),
  ];
  for (body, message) in cases {
    let res = patch_json(&fx.router, &path, &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }

  // Non-object bodies take the object message.
  for (raw, message) in [
    ("null", "Invalid input: expected object, received null"),
    ("[]", "Invalid input: expected object, received array"),
    ("\"hi\"", "Invalid input: expected object, received string"),
  ] {
    let res = send(
      &fx.router,
      Method::PATCH,
      &url(&path),
      Some("application/json"),
      raw,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{raw}"
    );
  }

  // Unknown keys are stripped, never rejected.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": version, "source": "stripped ok", "bogusKey": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
}

#[tokio::test]
async fn patch_precedence_body_guard_and_validator_before_handler() {
  let fx = make_fixture();
  let missing = "00000000-0000-4000-8000-000000000000";

  // Invalid body + missing page: the validator runs before the
  // handler in Bun, so the body error wins (400, not 404).
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(missing, "0"),
    &json!({"source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": VERSION_REQUIRED, "code": "invalid_request"})
  );

  // Wrong media type + missing page: the guard wins over everything.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&patch_diagram_path(missing, "0")),
    Some("text/plain"),
    "{\"version\":1,\"source\":\"x\"}",
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::UNSUPPORTED_MEDIA_TYPE,
    "{}",
    res.body
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json", "code": "unsupported_media_type"})
  );

  // Malformed JSON + missing page: 400 Invalid JSON from the guard.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&patch_diagram_path(missing, "0")),
    Some("application/json"),
    "{not json",
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid JSON", "code": "invalid_request"})
  );

  // Invalid body + bad index + existing page: body error wins.
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "abc"),
    &json!({"source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": VERSION_REQUIRED, "code": "invalid_request"})
  );
}

#[tokio::test]
async fn patch_not_found_cases() {
  let fx = make_fixture();

  // Non-diagram page type: surgery answers not_found.
  let markdown = create_ok(
    &fx.router,
    json!({
      "title": "Md",
      "pageType": "markdown",
      "content": json!({"version": 1, "markdown": "# heading"}).to_string()
    }),
  )
  .await;
  let markdown_id = markdown["id"].as_str().expect("id").to_string();
  let markdown_version = markdown["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&markdown_id, "0"),
    &json!({"version": markdown_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Diagram not found", "code": "not_found"})
  );

  // Empty rich content: not_found, not malformed.
  let empty = create_ok(&fx.router, json!({"title": "Empty", "content": "[]"})).await;
  let empty_id = empty["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &empty_id, "").await;
  let empty_version = get_page_ok(&fx.router, &empty_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&empty_id, "0"),
    &json!({"version": empty_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Diagram not found", "code": "not_found"})
  );

  // Trashed page: page-not-found (the living read fails first).
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let trashed_version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");
  let res = delete(&fx.router, &format!("/api/pages/{page_id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": trashed_version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
}
