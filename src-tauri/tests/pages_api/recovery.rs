use super::*;

#[tokio::test]
async fn revisions_list_undo_and_expiry() {
  let fx = make_fixture();
  let page = create_ok(&fx.router, json!({"title": "V1 Title"})).await;
  let id = page["id"].as_str().unwrap().to_string();

  // No revisions yet.
  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"revisions": []}));

  // An update captures a before_update revision.
  let res = patch_json(
    &fx.router,
    &format!("/api/pages/{id}"),
    &json!({"title": "V2 Title", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);

  let res = get(&fx.router, &format!("/api/pages/{id}/revisions")).await;
  let revisions = json_body(&res)["revisions"].as_array().unwrap().clone();
  assert_eq!(revisions.len(), 1);
  assert_eq!(revisions[0]["captureKind"], json!("before_update"));
  assert_eq!(revisions[0]["title"], json!("V1 Title"));
  assert_eq!(revisions[0]["pageId"], json!(id));
  let rev_id = revisions[0]["id"].as_str().unwrap().to_string();

  // Undo to the snapshot reverts the title.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/revisions/{rev_id}/restore"),
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["title"], json!("V1 Title"));

  // A bogus revision id on a living page is the 410 expired shape.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/revisions/00000000-0000-4000-8000-000000000000/restore"),
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::GONE);
  assert_eq!(
    json_body(&res),
    json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"})
  );

  // Missing page: revisions list 404s; restore answers not-in-trash.
  let res = get(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/revisions",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/revisions/00000000-0000-4000-8000-000000000000/restore",
    &json!({}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found in trash", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn conversion_pairs_and_refusals() {
  let fx = make_fixture();
  let code_content =
    json!({"version": 1, "language": "markdown", "source": "# Heading\n\nBody."}).to_string();
  let page = create_ok(
    &fx.router,
    json!({"title": "Code Page", "pageType": "code", "content": code_content}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();

  // Allowed, lossless pair: code(markdown) → markdown, no warning key.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert_eq!(
    body["conversion"],
    json!({"from": "code", "to": "markdown", "lossy": false})
  );
  assert!(body.get("warning").is_none(), "{body}");

  // Disallowed pair refuses 400 with the service message.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "html", "expectedVersion": 2}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Conversion from markdown to html is not available.", "code": "invalid_request"})
  );

  // Stale expectedVersion conflicts before pair checks matter.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{id}/convert"),
    &json!({"targetType": "code", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::CONFLICT);
  assert_eq!(
    json_body(&res),
    json!({"error": CONFLICT_MESSAGE, "code": "version_conflict"})
  );

  // Lossy pair carries the warning.
  let js_content =
    json!({"version": 1, "language": "javascript", "source": "const x = 1;"}).to_string();
  let js_page = create_ok(
    &fx.router,
    json!({"title": "JS Page", "pageType": "code", "content": js_content}),
  )
  .await;
  let js_id = js_page["id"].as_str().unwrap().to_string();
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["conversion"]["lossy"], json!(true));
  assert_eq!(
    body["warning"],
    json!("This conversion keeps the original as a revision you can restore. Some formatting or file data is not carried into the new type.")
  );

  // Validation and missing-page shapes.
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "bogus", "expectedVersion": 2}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert!(json_body(&res)["error"]
    .as_str()
    .unwrap()
    .starts_with("Invalid option: expected one of"));
  let res = post_json(
    &fx.router,
    &format!("/api/pages/{js_id}/convert"),
    &json!({"targetType": "markdown"}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"error": "Invalid input: expected number, received undefined", "code": "invalid_request"})
  );
  let res = post_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/convert",
    &json!({"targetType": "markdown", "expectedVersion": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Backlinks / outgoing links, recovery operations, body reader
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backlinks_links_and_recovery_operations() {
  let fx = make_fixture();
  let target = create_ok(&fx.router, json!({"title": "Target Page"})).await;
  let target_id = target["id"].as_str().unwrap().to_string();
  let link_content = json!([{
    "type": "paragraph",
    "content": [
      {"type": "text", "text": "See ", "styles": {}},
      {"type": "link", "href": format!("#/page/{target_id}"), "content": [{"type": "text", "text": "the target", "styles": {}}]}
    ]
  }])
  .to_string();
  let linker = create_ok(
    &fx.router,
    json!({"title": "Linker Page", "content": link_content}),
  )
  .await;
  let linker_id = linker["id"].as_str().unwrap().to_string();

  let res = get(&fx.router, &format!("/api/pages/{target_id}/backlinks")).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let backlinks = json_body(&res)["backlinks"].as_array().unwrap().clone();
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0]["id"], json!(linker_id));
  assert_eq!(backlinks[0]["title"], json!("Linker Page"));
  assert!(backlinks[0]["snippet"].is_string(), "{backlinks:?}");

  let res = get(&fx.router, &format!("/api/pages/{linker_id}/links")).await;
  let links = json_body(&res)["links"].as_array().unwrap().clone();
  assert_eq!(links.len(), 1);
  assert_eq!(links[0]["id"], json!(target_id));
  assert_eq!(links[0]["snippet"], Value::Null);

  // Unknown ids answer empty lists, never 404 (Bun parity).
  let res = get(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000/backlinks",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res), json!({"backlinks": []}));

  // Recovery operations view reflects the writes above.
  let res = patch_json(
    &fx.router,
    &format!("/api/pages/{linker_id}"),
    &json!({"title": "Linker Renamed", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = delete(&fx.router, &format!("/api/pages/{linker_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  let res = get(&fx.router, "/api/recovery/operations").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let operations = json_body(&res)["operations"].as_array().unwrap().clone();
  let kinds: Vec<&str> = operations
    .iter()
    .map(|op| op["operationKind"].as_str().unwrap())
    .collect();
  assert!(kinds.contains(&"page.update"), "{kinds:?}");
  assert!(kinds.contains(&"page.trash"), "{kinds:?}");
  let first = &operations[0];
  for key in [
    "id",
    "operationKind",
    "targetPageId",
    "targetAttachmentId",
    "beforeRevisionId",
    "afterRevisionId",
    "actor",
    "status",
    "createdAt",
  ] {
    assert!(first.get(key).is_some(), "operation key {key}: {first}");
  }
}
