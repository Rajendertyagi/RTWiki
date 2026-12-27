use super::*;

#[tokio::test]
async fn list_and_read_rich_diagrams() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(header_str(&res, "content-type"), Some("application/json"));
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  // Exact Bun wire shape: blockId omitted (not null) when absent.
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [
        {
          "index": 0,
          "blockId": "d1",
          "language": "plantuml",
          "source": "@startuml\nA --> B",
          "truncated": false
        },
        {
          "index": 1,
          "language": "mermaid",
          "source": "graph TD\n  X --> Y",
          "truncated": false
        }
      ],
      "total": 2
    })
  );

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/1")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"diagram": {
      "index": 1,
      "language": "mermaid",
      "source": "graph TD\n  X --> Y",
      "truncated": false
    }})
  );
}

#[tokio::test]
async fn list_diagram_page_blocks() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({
      "title": "Diagram Page",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [
          {"id": "a", "source": "first"},
          {"id": "b", "source": "second", "language": "graphviz"}
        ]
      }).to_string()
    }),
  )
  .await;
  let page_id = page["id"].as_str().expect("id");

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [
        {"index": 0, "blockId": "a", "language": "mermaid", "source": "first", "truncated": false},
        {"index": 1, "blockId": "b", "language": "graphviz", "source": "second", "truncated": false}
      ],
      "total": 2
    })
  );

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["diagram"]["source"], json!("first"));
}

#[tokio::test]
async fn empty_and_non_diagram_pages() {
  let fx = make_fixture();

  // Rich page with no diagram blocks: empty list, 404 for index 0.
  let prose = create_ok(
    &fx.router,
    json!({
      "title": "Prose",
      "content": rich(json!([
        {"type": "paragraph", "content": [{"type": "text", "text": "prose", "styles": {}}]}
      ]))
    }),
  )
  .await;
  let prose_id = prose["id"].as_str().expect("id");
  let res = get(&fx.router, &format!("/api/pages/{prose_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let res = get(&fx.router, &format!("/api/pages/{prose_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Diagram not found", "code": "not_found"})
  );

  // Non-diagram page type: same empty answers.
  let markdown = create_ok(
    &fx.router,
    json!({
      "title": "Md",
      "pageType": "markdown",
      "content": json!({"version": 1, "markdown": "# heading\n\n```mermaid\ngraph TD\n```"}).to_string()
    }),
  )
  .await;
  let markdown_id = markdown["id"].as_str().expect("id");
  let res = get(&fx.router, &format!("/api/pages/{markdown_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let res = get(&fx.router, &format!("/api/pages/{markdown_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);

  // Empty rich content ('') reads as no diagrams.
  let empty = create_ok(&fx.router, json!({"title": "Empty", "content": "[]"})).await;
  let empty_id = empty["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &empty_id, "").await;
  let res = get(&fx.router, &format!("/api/pages/{empty_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
}

#[tokio::test]
async fn malformed_stored_content_answers_422() {
  let fx = make_fixture();
  let page_id = rich_page_with_diagrams(&fx.router).await;

  // Not JSON at all.
  set_content(&fx.worker, &page_id, "not json").await;
  for path in [
    format!("/api/pages/{page_id}/diagrams"),
    format!("/api/pages/{page_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(
      res.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{path}: {}",
      res.body
    );
    assert_eq!(
      json_body(&res),
      json!({"error": "Stored rich content is not valid JSON.", "code": "invalid_request"}),
      "{path}"
    );
  }
  let version = get_page_ok(&fx.router, &page_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "0"),
    &json!({"version": version, "source": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Stored rich content is not valid JSON.", "code": "invalid_request"})
  );

  // Valid JSON, wrong shape.
  set_content(&fx.worker, &page_id, "{\"not\":\"an array\"}").await;
  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Stored rich content is not a block array.", "code": "invalid_request"})
  );

  // Malformed diagram-page content.
  let diagram_page = create_ok(
    &fx.router,
    json!({
      "title": "Broken Diagram",
      "pageType": "diagram",
      "content": json!({
        "version": 2,
        "type": "diagram",
        "blocks": [{"id": "main", "source": "graph TD\n A --> B"}]
      }).to_string()
    }),
  )
  .await;
  let diagram_id = diagram_page["id"].as_str().expect("id").to_string();
  set_content(&fx.worker, &diagram_id, "garbage").await;
  for path in [
    format!("/api/pages/{diagram_id}/diagrams"),
    format!("/api/pages/{diagram_id}/diagrams/0"),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(
      res.status,
      StatusCode::UNPROCESSABLE_ENTITY,
      "{path}: {}",
      res.body
    );
    assert!(json_body(&res)["error"].is_string(), "{path}");
  }
  let version = get_page_ok(&fx.router, &diagram_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&diagram_id, "0"),
    &json!({"version": version, "source": "graph LR\n X --> Y"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
}
