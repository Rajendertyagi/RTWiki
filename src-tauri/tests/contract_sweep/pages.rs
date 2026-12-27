use super::*;

// ---------------------------------------------------------------------------
// Pages CRUD + batch + trash/restore envelope
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_pages_crud_batch_trash_restore() {
  let fx = make_fixture();
  let r = &fx.router;

  // List + query refusal.
  let res = get(r, "/api/pages").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages");
  assert_eq!(json_body(&res)["total"], json!(0));
  let res = get(r, "/api/pages?limit=0").await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "GET /api/pages?limit=0",
  );

  // Create + validation refusal.
  let page = create_ok(r, json!({"title": "Sweep Page"})).await;
  let id = page["id"].as_str().expect("id").to_string();
  let res = post_json(r, "/api/pages", &json!({})).await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST /api/pages {}");

  // Batch create + refusal.
  let res = post_json(r, "/api/pages/batch", &json!({"pages": [{"title": "B1"}]})).await;
  assert_ok(&res, StatusCode::CREATED, true, "POST /api/pages/batch");
  let batch_id = json_body(&res)["pages"][0]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let res = post_json(r, "/api/pages/batch", &json!({"pages": []})).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST /api/pages/batch []",
  );

  // Batch move (root → root is a valid no-op move) + refusal.
  let res = post_json(
    r,
    "/api/pages/batch-move",
    &json!({"moves": [{"id": batch_id, "newParentId": null, "newPosition": 0}]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-move");
  assert_eq!(json_body(&res)["movedIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-move", &json!({"moves": []})).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST /api/pages/batch-move []",
  );

  // Get + missing.
  let res = get(r, &format!("/api/pages/{id}")).await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages/{id}");
  let res = get(r, &format!("/api/pages/{MISSING}")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "GET missing page");
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );

  // Update + CAS + validation.
  let res = patch_json(
    r,
    &format!("/api/pages/{id}"),
    &json!({"title": "Renamed", "version": 1}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "PATCH /api/pages/{id}");
  let res = patch_json(
    r,
    &format!("/api/pages/{id}"),
    &json!({"title": "Stale", "version": 1}),
  )
  .await;
  assert_error(&res, StatusCode::CONFLICT, true, "PATCH stale version");
  assert_eq!(json_body(&res)["code"], json!("version_conflict"));
  let res = patch_json(
    r,
    &format!("/api/pages/{id}"),
    &json!({"title": "NoVersion"}),
  )
  .await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "PATCH without version");

  // Duplicate + missing duplicate.
  let res = post_json(r, &format!("/api/pages/{id}/duplicate"), &json!({})).await;
  assert_ok(&res, StatusCode::CREATED, true, "POST duplicate");
  let res = post_json(r, &format!("/api/pages/{MISSING}/duplicate"), &json!({})).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "POST duplicate missing");

  // Trash (single + batch), trash list, restore (batch + single).
  let res = delete(r, &format!("/api/pages/{batch_id}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE /api/pages/{id}");
  assert_eq!(json_body(&res), json!({"ok": true}));
  let res = delete(r, &format!("/api/pages/{batch_id}")).await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "DELETE already trashed");
  let res = get(r, "/api/pages/trash").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/pages/trash");
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = post_json(r, "/api/pages/batch-restore", &json!({"ids": [batch_id]})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-restore");
  assert_eq!(json_body(&res)["restoredIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-restore", &json!({"ids": []})).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST /api/pages/batch-restore []",
  );
  let res = post_json(r, "/api/pages/batch-delete", &json!({"ids": [batch_id]})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/batch-delete");
  assert_eq!(json_body(&res)["trashedIds"], json!([batch_id]));
  let res = post_json(r, "/api/pages/batch-delete", &json!({"ids": []})).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST /api/pages/batch-delete []",
  );
  let res = post_json(r, &format!("/api/pages/{batch_id}/restore"), &json!({})).await;
  assert_ok(&res, StatusCode::OK, true, "POST /api/pages/{id}/restore");
  let res = post_json(r, &format!("/api/pages/{batch_id}/restore"), &json!({})).await;
  assert_error(
    &res,
    StatusCode::NOT_FOUND,
    true,
    "POST restore living page",
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found in trash", "code": "not_found"})
  );

  // Wrong method on a known path: Bun falls through to notFound.
  let res = send(
    r,
    Method::PUT,
    &url("/api/pages"),
    Some("application/json"),
    "{}",
  )
  .await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "PUT /api/pages");
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Hierarchy, conversion, links, revisions, permanent delete, recovery
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sweep_hierarchy_conversion_revisions_recovery() {
  let fx = make_fixture();
  let r = &fx.router;

  let parent = create_ok(r, json!({"title": "Parent"})).await;
  let parent_id = parent["id"].as_str().expect("id").to_string();
  let child = create_ok(r, json!({"title": "Child", "parentId": parent_id})).await;
  let child_id = child["id"].as_str().expect("id").to_string();

  // Move: to root succeeds; into itself refuses (hierarchy 400).
  let res = post_json(
    r,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": null, "newPosition": 0}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST move");
  assert!(json_body(&res)["page"].is_object());
  let child_version = json_body(&res)["page"]["version"]
    .as_i64()
    .expect("version");
  let res = post_json(
    r,
    &format!("/api/pages/{child_id}/move"),
    &json!({"newParentId": child_id, "newPosition": 0}),
  )
  .await;
  assert_error(&res, StatusCode::BAD_REQUEST, true, "POST move into itself");

  // Convert: the lossless code(markdown) → markdown pair succeeds;
  // an unavailable pair refuses; missing page answers 404.
  let code_page = create_ok(
    r,
    json!({
      "title": "Code Page",
      "pageType": "code",
      "content": json!({"version": 1, "language": "markdown", "source": "# Heading\n\nBody."}).to_string()
    }),
  )
  .await;
  let code_id = code_page["id"].as_str().expect("id").to_string();
  let res = post_json(
    r,
    &format!("/api/pages/{code_id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": code_page["version"]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST convert");
  let converted = json_body(&res);
  assert_eq!(converted["page"]["pageType"], json!("markdown"));
  assert_eq!(
    converted["conversion"],
    json!({"from": "code", "to": "markdown", "lossy": false})
  );
  let converted_version = converted["page"]["version"].as_i64().expect("version");
  let res = post_json(
    r,
    &format!("/api/pages/{code_id}/convert"),
    &json!({"targetType": "html", "expectedVersion": converted_version}),
  )
  .await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "POST convert unavailable pair",
  );
  let _ = child_version;
  let res = post_json(
    r,
    &format!("/api/pages/{MISSING}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_error(&res, StatusCode::NOT_FOUND, true, "POST convert missing");

  // Backlinks / links envelopes (empty for an unlinked page).
  let res = get(r, &format!("/api/pages/{parent_id}/backlinks")).await;
  assert_ok(&res, StatusCode::OK, true, "GET backlinks");
  assert_eq!(json_body(&res), json!({"backlinks": []}));
  let res = get(r, &format!("/api/pages/{parent_id}/links")).await;
  assert_ok(&res, StatusCode::OK, true, "GET links");
  assert_eq!(json_body(&res), json!({"links": []}));

  // Revisions: update creates a snapshot; list + restore round-trip;
  // unknown page/revision refuse.
  let res = patch_json(
    r,
    &format!("/api/pages/{parent_id}"),
    &json!({"title": "Parent v2", "version": parent["version"]}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "PATCH for revision");
  let res = get(r, &format!("/api/pages/{parent_id}/revisions")).await;
  assert_ok(&res, StatusCode::OK, true, "GET revisions");
  let revisions = json_body(&res)["revisions"]
    .as_array()
    .expect("revisions")
    .clone();
  assert!(!revisions.is_empty(), "update must capture a revision");
  let rev_id = revisions[0]["id"]
    .as_str()
    .expect("revision id")
    .to_string();
  let res = post_json(
    r,
    &format!("/api/pages/{parent_id}/revisions/{rev_id}/restore"),
    &json!({}),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "POST revision restore");
  let res = get(r, &format!("/api/pages/{MISSING}/revisions")).await;
  assert_error(
    &res,
    StatusCode::NOT_FOUND,
    true,
    "GET revisions missing page",
  );
  let res = post_json(
    r,
    &format!("/api/pages/{parent_id}/revisions/{MISSING}/restore"),
    &json!({}),
  )
  .await;
  // An unknown snapshot is expired recovery data (410 + code), as
  // Bun's revision-restore route maps it (pages.ts:621-623).
  assert_error(
    &res,
    StatusCode::GONE,
    true,
    "POST revision restore unknown",
  );
  assert_eq!(json_body(&res)["code"], json!("recovery_data_expired"));

  // Permanent delete: confirmation gate, then success after trashing.
  let res = delete(r, &format!("/api/pages/{child_id}/permanent")).await;
  assert_error(
    &res,
    StatusCode::BAD_REQUEST,
    true,
    "DELETE permanent unconfirmed",
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Permanent deletion requires confirmation", "code": "confirmation_required"})
  );
  let res = delete(r, &format!("/api/pages/{child_id}")).await;
  assert_ok(&res, StatusCode::OK, true, "DELETE trash before permanent");
  let res = delete(
    r,
    &format!("/api/pages/{child_id}/permanent?confirm=permanent"),
  )
  .await;
  assert_ok(&res, StatusCode::OK, true, "DELETE permanent confirmed");
  assert_eq!(json_body(&res), json!({"ok": true}));

  // Recovery operations list.
  let res = get(r, "/api/recovery/operations").await;
  assert_ok(&res, StatusCode::OK, true, "GET /api/recovery/operations");
  assert!(json_body(&res)["operations"].is_array());
}
