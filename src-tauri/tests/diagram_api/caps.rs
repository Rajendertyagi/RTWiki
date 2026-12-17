use super::*;

#[tokio::test]
async fn count_and_depth_caps_on_read_and_edit() {
  let fx = make_fixture();

  // 51 diagram blocks: the list exposes 50; index 49 edits, 50 is 404.
  let blocks: Vec<Value> = (0..51)
    .map(|i| json!({"type": "diagram", "content": format!("source {i}")}))
    .collect();
  let page = create_ok(
    &fx.router,
    json!({"title": "Many", "content": rich(json!(blocks))}),
  )
  .await;
  let page_id = page["id"].as_str().expect("id").to_string();
  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["total"], json!(50));
  assert_eq!(body["diagrams"].as_array().expect("diagrams").len(), 50);
  assert_eq!(
    body["diagrams"][49],
    json!({"index": 49, "language": "mermaid", "source": "source 49", "truncated": false})
  );

  let version = page["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "49"),
    &json!({"version": version, "source": "source 49 updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated_version = json_body(&res)["page"]["version"].as_i64().expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&page_id, "50"),
    &json!({"version": updated_version, "source": "source 50 updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Diagram not found"}));

  // Depth 64 is reachable and editable.
  let at_cap = create_ok(
    &fx.router,
    json!({"title": "At Cap", "content": rich(json!([nested_diagram(64, "at-cap source")]))}),
  )
  .await;
  let at_cap_id = at_cap["id"].as_str().expect("id").to_string();
  let res = get(&fx.router, &format!("/api/pages/{at_cap_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "diagrams": [{"index": 0, "language": "mermaid", "source": "at-cap source", "truncated": false}],
      "total": 1
    })
  );
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&at_cap_id, "0"),
    &json!({"version": at_cap["version"], "source": "at-cap updated"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  // Depth 65 stored directly: read omits it; edit answers 422
  // (the update path validates the whole document first).
  let beyond = create_ok(&fx.router, json!({"title": "Beyond", "content": "[]"})).await;
  let beyond_id = beyond["id"].as_str().expect("id").to_string();
  let beyond_content = rich(json!([nested_diagram(65, "beyond-cap source")]));
  set_content(&fx.worker, &beyond_id, &beyond_content).await;
  let res = get(&fx.router, &format!("/api/pages/{beyond_id}/diagrams")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"diagrams": [], "total": 0}));
  let beyond_version = get_page_ok(&fx.router, &beyond_id).await["version"]
    .as_i64()
    .expect("version");
  let res = patch_json(
    &fx.router,
    &patch_diagram_path(&beyond_id, "0"),
    &json!({"version": beyond_version, "source": "edited"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
  assert_eq!(
    get_page_ok(&fx.router, &beyond_id).await["content"],
    json!(beyond_content)
  );
}

#[tokio::test]
async fn oversized_stored_source_reads_truncated() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Big", "content": "[]"})).await;
  let page_id = page["id"].as_str().expect("id").to_string();
  let big_source = "x".repeat(100_001);
  set_content(
    &fx.worker,
    &page_id,
    &rich(json!([{"type": "diagram", "content": big_source}])),
  )
  .await;

  let res = get(&fx.router, &format!("/api/pages/{page_id}/diagrams/0")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let diagram = json_body(&res)["diagram"].clone();
  assert_eq!(diagram["truncated"], json!(true));
  assert_eq!(diagram["source"].as_str().expect("source").chars().count(), 100_000);
}

// ---------------------------------------------------------------------------
// Title length: Zod v4 code points, route and service in agreement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn title_length_counts_code_points_end_to_end() {
  let fx = make_fixture();
  let astral_200 = "\u{1F600}".repeat(200);
  let astral_201 = "\u{1F600}".repeat(201);

  // 200 astral characters (400 UTF-16 units) pass create + read.
  let page = create_ok(&fx.router, json!({"title": astral_200})).await;
  assert_eq!(page["title"], json!(astral_200));
  let page_id = page["id"].as_str().expect("id").to_string();
  let version = page["version"].as_i64().expect("version");

  // 201 astral characters refuse with Bun's Zod message.
  let res = post_json(&fx.router, "/api/pages", &json!({"title": astral_201})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );

  // BMP boundary unchanged.
  let res = post_json(&fx.router, "/api/pages", &json!({"title": "x".repeat(201)})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );
  create_ok(&fx.router, json!({"title": "x".repeat(200)})).await;

  // The service agrees on update too: 200 astral passes, 201 refuses.
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&format!("/api/pages/{page_id}")),
    Some("application/json"),
    &json!({"title": astral_200, "version": version}).to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let version = json_body(&res)["page"]["version"].as_i64().expect("version");
  let res = send(
    &fx.router,
    Method::PATCH,
    &url(&format!("/api/pages/{page_id}")),
    Some("application/json"),
    &json!({"title": astral_201, "version": version}).to_string(),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too big: expected string to have <=200 characters"})
  );
}

// ---------------------------------------------------------------------------
// Manifest parity incl. diagrams; attachments route deferred (Phase 5)
// ---------------------------------------------------------------------------
