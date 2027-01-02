use super::*;

#[tokio::test]
async fn duplicate_and_single_delete() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({"title": "Original Page", "content": rich_doc("content here")}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();

  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/duplicate"),
    &json!({}),
  )
  .await;
  // Duplicate takes no body; an empty JSON object is not required —
  // Bun's handler never reads one. (Sent here as {} for uniformity;
  // the no-body form is exercised below via DELETE-free path.)
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let copy = json_body(&res)["page"].clone();
  assert_ne!(copy["id"], page["id"]);
  assert_eq!(copy["title"], json!("Original Page - Copy"));
  assert_eq!(copy["content"], page["content"]);

  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/duplicate",
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );

  // Soft delete: 200 {ok:true}; the page then 404s everywhere living.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Moves: single + batch, cycle and unknown refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn move_single_and_batch() {
  let fx = make_fixture();
  let parent = create_ok(&fx.router, json!({"title": "Parent"})).await;
  let child = create_ok(&fx.router, json!({"title": "Child"})).await;
  let parent_id = parent["id"].as_str().unwrap().to_string();
  let child_id = child["id"].as_str().unwrap().to_string();

  // Single move under the parent.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": parent_id, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let moved = json_body(&res);
  assert_eq!(moved["page"]["parentId"], json!(parent_id));
  assert_eq!(moved["originParentId"], Value::Null);
  assert_eq!(moved["destinationParentId"], json!(parent_id));
  assert!(
    moved["destinationSiblings"]
      .as_array()
      .unwrap()
      .iter()
      .any(|s| s["id"] == json!(child_id)),
    "{moved}"
  );
  assert!(
    moved["originSiblings"]
      .as_array()
      .unwrap()
      .iter()
      .all(|s| s["id"] != json!(child_id)),
    "{moved}"
  );

  // Cycle: moving the parent under its own child refuses 400.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{parent_id}/move"),
    &json!({"newParentId": child_id, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Cannot move a page into itself or its descendants", "code": "invalid_request"})
  );

  // Unknown page / unknown parent: hierarchy 404s.
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/move",
    &json!({"newParentId": null, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": "00000000-0000-4000-8000-000000000000", "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Parent page not found", "code": "not_found"})
  );

  // Move validation messages.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected string, received undefined", "code": "invalid_request"})
  );
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": null, "newPosition": -1}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected number to be >=0", "code": "invalid_request"})
  );

  // Batch move: two roots under the parent in one transaction.
  let a = create_ok(&fx.router, json!({"title": "Batch A"})).await;
  let b = create_ok(&fx.router, json!({"title": "Batch B"})).await;
  let a_id = a["id"].as_str().unwrap().to_string();
  let b_id = b["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [
      {"id": a_id, "newParentId": parent_id, "newPosition": 1},
      {"id": b_id, "newParentId": parent_id, "newPosition": 2},
    ]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"movedIds": [a_id, b_id], "total": 2})
  );

  // Batch move with an unknown id rolls the whole batch back.
  let c = create_ok(&fx.router, json!({"title": "Batch C"})).await;
  let c_id = c["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [
      {"id": c_id, "newParentId": parent_id, "newPosition": 3},
      {"id": "00000000-0000-4000-8000-000000000000", "newParentId": null, "newPosition": 0},
    ]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
  let res = get(&fx.router, &format!("/api/pages/{c_id}")).await;
  assert_eq!(json_body(&res)["page"]["parentId"], Value::Null);
}

#[tokio::test]
async fn batch_move_preserve_subtrees_false_outdents_parent_child_and_rolls_back() {
  let fx = make_fixture();
  let root = create_ok(&fx.router, json!({"title": "Root"})).await;
  let root_id = root["id"].as_str().unwrap().to_string();
  let parent = create_ok(&fx.router, json!({"title": "Parent", "parentId": root_id})).await;
  let parent_id = parent["id"].as_str().unwrap().to_string();
  let child = create_ok(&fx.router, json!({"title": "Child", "parentId": parent_id})).await;
  let child_id = child["id"].as_str().unwrap().to_string();

  // Default preserveSubtrees (omitted / true) keeps child nested under parent.
  let dest = create_ok(&fx.router, json!({"title": "Dest"})).await;
  let dest_id = dest["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [
      {"id": parent_id, "newParentId": dest_id, "newPosition": 0},
      {"id": child_id, "newParentId": null, "newPosition": 2},
    ]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"movedIds": [parent_id], "total": 1}));
  let child_doc = get(&fx.router, &format!("/api/pages/{child_id}")).await;
  assert_eq!(json_body(&child_doc)["page"]["parentId"], json!(parent_id));

  // preserveSubtrees: false applies both moves in order (parent + child both become root siblings).
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({
      "preserveSubtrees": false,
      "moves": [
        {"id": parent_id, "newParentId": null, "newPosition": 2},
        {"id": child_id, "newParentId": null, "newPosition": 3},
      ]
    }),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"movedIds": [parent_id, child_id], "total": 2}));
  let p_after = get(&fx.router, &format!("/api/pages/{parent_id}")).await;
  let c_after = get(&fx.router, &format!("/api/pages/{child_id}")).await;
  assert_eq!(json_body(&p_after)["page"]["parentId"], Value::Null);
  assert_eq!(json_body(&c_after)["page"]["parentId"], Value::Null);

  // Rollback when a later move in explicit mode fails (cycle): first move must not stick.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({
      "preserveSubtrees": false,
      "moves": [
        {"id": parent_id, "newParentId": root_id, "newPosition": 0},
        {"id": root_id, "newParentId": parent_id, "newPosition": 0},
      ]
    }),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
  let p_rolled = get(&fx.router, &format!("/api/pages/{parent_id}")).await;
  assert_eq!(json_body(&p_rolled)["page"]["parentId"], Value::Null);

  // Invalid preserveSubtrees type returns 400.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({
      "preserveSubtrees": "no",
      "moves": [{"id": parent_id, "newParentId": null, "newPosition": 0}]
    }),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
}

#[tokio::test]
async fn max_uuid_parent_is_not_a_validation_error() {
  // The max UUID is accepted by Zod's `.uuid()` (probed against the
  // installed Zod 4.6.7 build; lowercase literal only), so as a
  // parentId it reaches the service and answers Bun's 404
  // "Parent page not found" — never 400 "Invalid UUID". As a batch
  // id it is simply unknown: empty-batch 200s, as Bun answers.
  const MAX_UUID: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";
  let fx = make_fixture();

  let res = post_json(
    &fx.router,
    "/api/pages",
    &json!({"title": "Orphan Max", "parentId": MAX_UUID}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Parent page not found", "code": "not_found"})
  );

  let page = create_ok(&fx.router, json!({"title": "Movable"})).await;
  let id = page["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/move"),
    &json!({"newParentId": MAX_UUID, "newPosition": 0}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Parent page not found", "code": "not_found"})
  );

  let res = post_json(
    &fx.router,
    "/api/pages/batch-move",
    &json!({"moves": [{"id": id, "newParentId": MAX_UUID, "newPosition": 0}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Parent page not found", "code": "not_found"})
  );

  // Unknown-id batches stay empty 200s (not 400).
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": [MAX_UUID]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"trashedIds": [], "total": 0}));
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [MAX_UUID]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"restoredIds": [], "total": 0}));
}

// ---------------------------------------------------------------------------
// Batch create
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_create_atomic() {
  let fx = make_fixture();
  let res = post_json(
    &fx.router,
    "/api/pages/batch",
    &json!({"pages": [{"title": "One"}, {"title": "Two", "pageType": "markdown"}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
  let pages = json_body(&res)["pages"].as_array().unwrap().clone();
  assert_eq!(pages.len(), 2);
  assert_eq!(pages[1]["pageType"], json!("markdown"));

  // One bad item refuses the whole batch; nothing is created.
  let res = post_json(
    &fx.router,
    "/api/pages/batch",
    &json!({"pages": [{"title": "Good"}, {"title": ""}]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected string to have >=1 characters", "code": "invalid_request"})
  );
  let res = get(&fx.router, "/api/pages").await;
  assert_eq!(json_body(&res)["total"], json!(2));

  // Array-level refusals precede item checks.
  let res = post_json(&fx.router, "/api/pages/batch", &json!({"pages": []})).await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Too small: expected array to have >=1 items", "code": "invalid_request"})
  );
  let res = post_json(&fx.router, "/api/pages/batch", &json!({})).await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected array, received undefined", "code": "invalid_request"})
  );
}

// ---------------------------------------------------------------------------
// Batch trash (deepest-first), trash list, batch + single restore
// ---------------------------------------------------------------------------
