use super::*;

async fn make_chain(router: &axum::Router) -> (String, String, String) {
  let parent = create_ok(router, json!({"title": "Chain Parent"})).await;
  let parent_id = parent["id"].as_str().unwrap().to_string();
  let child = create_ok(
    router,
    json!({"title": "Chain Child", "parentId": parent_id}),
  )
  .await;
  let child_id = child["id"].as_str().unwrap().to_string();
  let grandchild = create_ok(
    router,
    json!({"title": "Chain Grandchild", "parentId": child_id}),
  )
  .await;
  let grandchild_id = grandchild["id"].as_str().unwrap().to_string();
  (parent_id, child_id, grandchild_id)
}

#[tokio::test]
async fn batch_trash_deepest_first_and_restore() {
  let fx = make_fixture();
  let (parent_id, child_id, grandchild_id) = make_chain(&fx.router).await;

  // Input order parent/grandchild/child; response is deepest-first.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": [parent_id, grandchild_id, child_id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"trashedIds": [grandchild_id, child_id, parent_id], "total": 3})
  );

  // Trash list shows all three with deletedAt set.
  let res = get(&fx.router, "/api/pages/trash").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(3));
  assert!(body["pages"]
    .as_array()
    .unwrap()
    .iter()
    .all(|p| p["deletedAt"].is_string()));

  // All-unknown batch is a 200 with an empty list, not a 400.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": ["00000000-0000-4000-8000-000000000000"]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"trashedIds": [], "total": 0}));

  // Batch restore is shallowest-first regardless of input order.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [grandchild_id, child_id, parent_id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"restoredIds": [parent_id, child_id, grandchild_id], "total": 3})
  );
  let res = get(&fx.router, &format!("/api/pages/{grandchild_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["page"]["parentId"], json!(child_id));

  // Batch validation: bad UUID refuses before anything moves.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-delete",
    &json!({"ids": ["nope"]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid UUID", "code": "invalid_request"})
  );
}

#[tokio::test]
async fn single_restore_and_permanent_delete() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Restore Me"})).await;
  let id = page["id"].as_str().unwrap().to_string();

  // Restoring a living page is "not found in trash".
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found in trash", "code": "not_found"})
  );

  // Trash it, then restore it back to living.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["id"], json!(id));
  assert_eq!(json_body(&res)["page"]["deletedAt"], Value::Null);

  // Permanent delete needs the explicit confirmation parameter.
  let res = delete(&fx.router, &format!("/api/pages/{id}/permanent")).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Permanent deletion requires confirmation", "code": "confirmation_required"})
  );

  // A living page cannot be permanently deleted even with confirm.
  let res = delete(
    &fx.router,
    &format!("/api/pages/{id}/permanent?confirm=permanent"),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found in trash", "code": "not_found"})
  );

  // Trashed + confirm: gone for good, revisions included.
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = delete(
    &fx.router,
    &format!("/api/pages/{id}/permanent?confirm=permanent"),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
}

#[tokio::test]
async fn single_trash_restore_corrupt_snapshot_is_generic_500() {
  // The single trash-restore route is Bun's one exception: it does
  // not map `RecoveryDataExpiredError`, so a corrupt pre-delete
  // snapshot answers the catch-all generic 500
  // (`pages.ts:827-829`), while batch-restore maps the same error
  // to 410 `recovery_data_expired`. Corrupt the snapshot's
  // children JSON (still non-NULL and recent, so the latest-snapshot
  // lookup selects it and strict validation then fails).
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "Corrupt Restore"})).await;
  let id = page["id"].as_str().unwrap().to_string();
  let res = delete(&fx.router, &format!("/api/pages/{id}")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let corrupt_id = id.clone();
  fx.worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE page_revisions SET children_snapshot = 'not json' \
         WHERE page_id = ?1 AND capture_kind = 'before_soft_delete'",
        rusqlite::params![corrupt_id],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt snapshot");

  // Single restore: generic 500, no leaked detail, page stays trashed.
  let res = post_json(&fx.router, &format!("/api/pages/{id}/restore"), &json!({})).await;
  assert_eq!(
    res.status,
    StatusCode::INTERNAL_SERVER_ERROR,
    "{}",
    res.body
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Internal server error", "code": "internal_error"})
  );

  // Batch restore of the same page: the mapped 410 shape.
  let res = post_json(
    &fx.router,
    "/api/pages/batch-restore",
    &json!({"ids": [id]}),
  )
  .await;
  assert_eq!(res.status, StatusCode::GONE, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"})
  );
}

// ---------------------------------------------------------------------------
// Revisions: list, undo, expired snapshot
// ---------------------------------------------------------------------------
