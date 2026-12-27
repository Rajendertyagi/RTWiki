use super::*;

#[tokio::test]
async fn missing_and_trashed_page_answer_404_before_index() {
  let fx = make_fixture();
  let missing = "00000000-0000-4000-8000-000000000000";

  for path in [
    format!("/api/pages/{missing}/diagrams"),
    format!("/api/pages/{missing}/diagrams/0"),
    // Page-not-found wins over a malformed index (pages.ts:468-474).
    format!("/api/pages/{missing}/diagrams/abc"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": "Page not found", "code": "not_found"}),
      "{path}"
    );
  }
  // Same precedence on edit, with a valid body.
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(missing, "abc"),
    &json!({"version": 1, "source": "graph TD\n A --> B"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );

  // Trashed pages are not found either (living-page read).
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let res = delete(&fx.router, &format!("/api/pages/{page_id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  for path in [
    format!("/api/pages/{page_id}/diagrams"),
    format!("/api/pages/{page_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": "Page not found", "code": "not_found"}),
      "{path}"
    );
  }
}

#[tokio::test]
async fn index_parsing_and_out_of_range() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;
  let version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");

  // Non-decimal forms refuse on read and edit alike (400).
  for bad in ["-1", "1.5", "abc", "0x10", "1e1", "%20%20"] {
    let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/{bad}")).await;
    assert_eq!(
      res.status,
      StatusCode::BAD_REQUEST,
      "GET {bad}: {}",
      res.body
    );
    assert_eq!(
      json_body(&res),
      json!({"error": INDEX_MESSAGE, "code": "invalid_request"}),
      "GET {bad}"
    );
    let res = patch_json(
      &fx.router,
      &patch_diagram_path(&page_id, bad),
      &json!({"version": version, "source": "graph TD\n A --> B"}),
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::BAD_REQUEST,
      "PATCH {bad}: {}",
      res.body
    );
    assert_eq!(
      json_body(&res),
      json!({"error": INDEX_MESSAGE, "code": "invalid_request"}),
      "PATCH {bad}"
    );
  }

  // Valid integers past the end are 404, including digit strings
  // beyond the safe-integer range (still a valid address format).
  for index in ["2", "99", "99999999999999999999999999"] {
    let res = get(
      &fx.router,
      &format!("/api/pages/{page_id}/diagrams/{index}"),
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::NOT_FOUND,
      "GET {index}: {}",
      res.body
    );
    assert_eq!(
      json_body(&res),
      json!({"error": "Diagram not found", "code": "not_found"}),
      "GET {index}"
    );
    let res = patch_json(
      &fx.router,
      &patch_diagram_path(&page_id, index),
      &json!({"version": version, "source": "x"}),
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::NOT_FOUND,
      "PATCH {index}: {}",
      res.body
    );
    assert_eq!(
      json_body(&res),
      json!({"error": "Diagram not found", "code": "not_found"}),
      "PATCH {index}"
    );
  }
}

// ---------------------------------------------------------------------------
// Targeted edit
// ---------------------------------------------------------------------------
