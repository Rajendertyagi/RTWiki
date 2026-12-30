use super::*;

#[tokio::test]
async fn create_get_list_search_and_filters() {
  let fx = make_fixture();
  let quantum = create_ok(
    &fx.router,
    json!({"title": "Quantum Physics Notes", "content": rich_doc("quarks")}),
  )
  .await;
  assert_eq!(quantum["pageType"], json!("rich"));
  assert_eq!(quantum["version"], json!(1));
  assert_eq!(quantum["parentId"], Value::Null);
  assert_eq!(quantum["deletedAt"], Value::Null);
  assert_eq!(quantum["icon"], Value::Null);
  assert_eq!(quantum["isTemplate"], json!(false));
  // Single-page DTOs carry no backlinkCount (Bun contract).
  assert!(quantum.get("backlinkCount").is_none(), "{quantum}");
  let quantum_id = quantum["id"].as_str().expect("id").to_string();

  create_ok(
    &fx.router,
    json!({"title": "History Timeline", "content": rich_doc("dates")}),
  )
  .await;
  create_ok(
    &fx.router,
    json!({"title": "My Template", "isTemplate": true}),
  )
  .await;
  create_ok(
    &fx.router,
    json!({"title": "My Snippet", "isSnippet": true}),
  )
  .await;

  // Get by id round-trips the created DTO.
  let res = get(&fx.router, &format!("/api/pages/{quantum_id}")).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["page"], quantum);
  assert_eq!(header_str(&res, "content-type"), Some("application/json"));
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));

  // Search by title substring and by content text.
  let res = get(&fx.router, "/api/pages?q=Physics").await;
  let body = json_body(&res);
  let titles: Vec<&str> = body["pages"]
    .as_array()
    .expect("pages")
    .iter()
    .map(|p| p["title"].as_str().unwrap())
    .collect();
  assert_eq!(titles, ["Quantum Physics Notes"]);
  // List DTOs carry backlinkCount (service merge).
  assert_eq!(body["pages"][0]["backlinkCount"], json!(0));

  let res = get(&fx.router, "/api/pages?q=quarks").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["id"], json!(quantum_id));

  // Empty q is no search at all (Bun `|| undefined`).
  let res = get(&fx.router, "/api/pages?q=").await;
  assert_eq!(json_body(&res)["total"], json!(4));

  // Pagination window: limit/offset slice the same ordering.
  let res = get(&fx.router, "/api/pages?limit=2&offset=0").await;
  let first_window = json_body(&res);
  assert_eq!(first_window["pages"].as_array().unwrap().len(), 2);
  assert_eq!(first_window["total"], json!(4));
  let res = get(&fx.router, "/api/pages?limit=2&offset=2").await;
  let second_window = json_body(&res);
  assert_eq!(second_window["pages"].as_array().unwrap().len(), 2);
  let first_ids: Vec<&str> = first_window["pages"]
    .as_array()
    .unwrap()
    .iter()
    .map(|p| p["id"].as_str().unwrap())
    .collect();
  let second_ids: Vec<&str> = second_window["pages"]
    .as_array()
    .unwrap()
    .iter()
    .map(|p| p["id"].as_str().unwrap())
    .collect();
  assert!(first_ids.iter().all(|id| !second_ids.contains(id)));

  // Template/snippet filters.
  let res = get(&fx.router, "/api/pages?template=true").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["title"], json!("My Template"));
  let res = get(&fx.router, "/api/pages?snippet=true").await;
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  assert_eq!(body["pages"][0]["title"], json!("My Snippet"));
}

#[tokio::test]
async fn list_query_validation() {
  let fx = make_fixture();
  create_ok(&fx.router, json!({"title": "Only Page"})).await;

  // Overlong search term (201 chars) refuses, never clamps.
  let long_q = "x".repeat(201);
  let res = get(&fx.router, &format!("/api/pages?q={long_q}")).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Search text is limited to 200 characters. Shorten your search.", "code": "invalid_request"})
  );

  for query in [
    "limit=0",
    "limit=101",
    "limit=abc",
    "limit=1.5",
    "limit=",
    "offset=-1",
    "offset=abc",
    "offset=0.5",
  ] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(
      json_body(&res),
      json!({"error": PAGINATION_MESSAGE, "code": "invalid_request"}),
      "{query}"
    );
  }

  for query in ["template=yes", "template=false", "template=", "snippet=1"] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Invalid filter: template and snippet accept only 'true'", "code": "invalid_request"}),
      "{query}"
    );
  }

  // Boundary values pass.
  for query in ["limit=1", "limit=100", "offset=0", "limit=100&offset=9999"] {
    let res = get(&fx.router, &format!("/api/pages?{query}")).await;
    assert_eq!(res.status, StatusCode::OK, "{query}: {}", res.body);
  }
}

/// The pages routes use the one shared `http::query::query_first`
/// (Phase 4 hardening, finding 6): Hono's `c.req.query` semantics are
/// first value wins, `+` decodes to a space, percent escapes decode
/// (keys included) and malformed escapes stay literal.
#[tokio::test]
async fn list_query_parsing_matches_url_search_params() {
  let fx = make_fixture();
  create_ok(
    &fx.router,
    json!({"title": "100% Literal", "content": rich_doc("needle")}),
  )
  .await;

  // Percent-encoded value decodes before the search runs.
  let res = get(&fx.router, "/api/pages?q=100%25").await;
  assert_eq!(json_body(&res)["total"], json!(1));
  // `+` is a space too.
  let res = get(&fx.router, "/api/pages?q=100%25+Literal").await;
  assert_eq!(json_body(&res)["total"], json!(1));
  // The key is decoded as well (`%71` is `q`).
  let res = get(&fx.router, "/api/pages?%71=needle").await;
  assert_eq!(json_body(&res)["total"], json!(1));
  // First value wins: the second `q` is ignored.
  let res = get(&fx.router, "/api/pages?q=needle&q=missing").await;
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = get(&fx.router, "/api/pages?q=missing&q=needle").await;
  assert_eq!(json_body(&res)["total"], json!(0));
  // A malformed escape stays literal: `100%` matches the title's `100%`.
  let res = get(&fx.router, "/api/pages?q=100%").await;
  assert_eq!(json_body(&res)["total"], json!(1));
  let res = get(&fx.router, "/api/pages?q=%zz").await;
  assert_eq!(json_body(&res)["total"], json!(0));
}

// ---------------------------------------------------------------------------
// Create validation (Zod first-issue messages)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_validation_messages() {
  let fx = make_fixture();
  let cases: Vec<(Value, &str)> = vec![
    (json!({}), "Invalid input: expected string, received undefined"),
    (
      json!({"title": ""}),
      "Too small: expected string to have >=1 characters",
    ),
    (
      json!({"title": "x".repeat(201)}),
      "Too big: expected string to have <=200 characters",
    ),
    (
      json!({"title": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"title": "t", "pageType": "bogus"}),
      "Invalid option: expected one of \"rich\"|\"html\"|\"diagram\"|\"markdown\"|\"code\"|\"file\"|\"render\"",
    ),
    (
      json!({"title": "t", "content": 5}),
      "Invalid input: expected string, received number",
    ),
    (json!({"title": "t", "parentId": "nope"}), "Invalid UUID"),
    (
      json!({"title": "t", "parentId": 5}),
      "Invalid input: expected string, received number",
    ),
    (
      json!({"title": "t", "icon": "bogus"}),
      "Invalid option: expected one of \"note\"|\"book\"|\"star\"|\"heart\"|\"idea\"|\"question\"|\"warning\"|\"check\"|\"code\"|\"file\"|\"folder\"|\"calendar\"|\"link\"|\"photo\"|\"music\"|\"rocket\"",
    ),
    (
      json!({"title": "t", "color": "bogus"}),
      "Invalid option: expected one of \"gray\"|\"red\"|\"pink\"|\"grape\"|\"violet\"|\"blue\"|\"cyan\"|\"teal\"|\"green\"|\"lime\"|\"yellow\"|\"orange\"",
    ),
    (
      json!({"title": "t", "templateId": null}),
      "Invalid input: expected string, received null",
    ),
    (
      json!({"title": "t", "isTemplate": "yes"}),
      "Invalid input: expected boolean, received string",
    ),
    // Declaration order: title beats pageType; pageType beats parentId.
    (
      json!({"title": "", "pageType": "bogus"}),
      "Too small: expected string to have >=1 characters",
    ),
    (
      json!({"title": "t", "pageType": "bogus", "parentId": "nope"}),
      "Invalid option: expected one of \"rich\"|\"html\"|\"diagram\"|\"markdown\"|\"code\"|\"file\"|\"render\"",
    ),
  ];
  for (body, message) in cases {
    let res = post_json(&fx.router, "/api/pages", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}: {}", res.body);
    assert_eq!(
      json_body(&res),
      json!({"error": message, "code": "invalid_request"}),
      "{body}"
    );
  }

  // Non-object bodies.
  for (raw, message) in [
    ("null", "Invalid input: expected object, received null"),
    ("[]", "Invalid input: expected object, received array"),
    ("\"hi\"", "Invalid input: expected object, received string"),
    ("5", "Invalid input: expected object, received number"),
  ] {
    let res = send(
      &fx.router,
      Method::POST,
      &url("/api/pages"),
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

  // Unknown keys are stripped (Zod default), never rejected.
  let page = create_ok(
    &fx.router,
    json!({"title": "Stripped", "bogusKey": 1, "another": {"x": 2}}),
  )
  .await;
  assert_eq!(page["title"], json!("Stripped"));

  // Unknown parent is a hierarchy 404 from the service transaction.
  let res = post_json(
    &fx.router,
    "/api/pages",
    &json!({"title": "Orphan", "parentId": "00000000-0000-4000-8000-000000000000"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Parent page not found", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Update: CAS, version requirement, presence rejections, identity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn update_cas_and_validation() {
  let fx = make_fixture();
  let page = create_ok(
    &fx.router,
    json!({"title": "Original", "icon": "star", "color": "red"}),
  )
  .await;
  let id = page["id"].as_str().unwrap().to_string();
  let path = format!("/api/pages/{id}");

  // Happy path: title update bumps the version; omitted icon untouched.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"title": "Updated", "version": 1}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let updated = json_body(&res)["page"].clone();
  assert_eq!(updated["title"], json!("Updated"));
  assert_eq!(updated["version"], json!(2));
  assert_eq!(updated["icon"], json!("star"));
  assert_eq!(updated["color"], json!("red"));

  // Stale version: 409 with Bun's exact conflict text.
  let res = patch_json(&fx.router, &path, &json!({"title": "Stale", "version": 1})).await;
  assert_eq!(res.status, StatusCode::CONFLICT);
  assert_eq!(
    json_body(&res),
    json!({"error": CONFLICT_MESSAGE, "code": "version_conflict"})
  );

  // Missing/invalid version: the schema's custom message, always 400.
  for body in [
    json!({"title": "x"}),
    json!({"version": "2"}),
    json!({"version": 0}),
    json!({"version": -1}),
    json!({"version": 1.5}),
    json!({"version": null}),
  ] {
    let res = patch_json(&fx.router, &path, &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      json_body(&res),
      json!({"error": VERSION_REQUIRED, "code": "invalid_request"}),
      "{body}"
    );
  }

  // Presence rejections run before schema parsing.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": 2, "pageType": "html"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page type conversion is not supported", "code": "invalid_request"})
  );
  let res = patch_json(&fx.router, &path, &json!({"version": 2, "parentId": null})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Use POST /api/pages/:id/move to change page hierarchy", "code": "invalid_request"})
  );

  // Icon null clears; a following omitted icon leaves the clear alone.
  let res = patch_json(&fx.router, &path, &json!({"version": 2, "icon": null})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["page"]["icon"], Value::Null);
  let res = patch_json(&fx.router, &path, &json!({"version": 3, "title": "Again"})).await;
  assert_eq!(json_body(&res)["page"]["icon"], Value::Null);

  // Unknown keys stripped; bad enum still refused.
  let res = patch_json(
    &fx.router,
    &path,
    &json!({"version": 4, "bogus": 1, "title": "Fine"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = patch_json(&fx.router, &path, &json!({"version": 5, "icon": "bogus"})).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert!(json_body(&res)["error"]
    .as_str()
    .unwrap()
    .starts_with("Invalid option: expected one of"));

  // Missing page: 404 Page not found (after validation passes).
  let res = patch_json(
    &fx.router,
    "/api/pages/00000000-0000-4000-8000-000000000000",
    &json!({"version": 1, "title": "x"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Page not found", "code": "not_found"})
  );
}

// ---------------------------------------------------------------------------
// Duplicate, single delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_pages_tree_returns_ordered_summaries_without_content_and_with_backlinks() {
  let fx = make_fixture();

  let root_b = json_body(
    &post_json(
      &fx.router,
      "/api/pages",
      &json!({
        "title": "Root B",
        "pageType": "markdown",
        "content": json!({"version": 1, "markdown": "# Root B body"}).to_string()
      }),
    )
    .await,
  )["page"]["id"]
    .as_str()
    .unwrap()
    .to_string();

  let root_a = json_body(
    &post_json(
      &fx.router,
      "/api/pages",
      &json!({
        "title": "Root A",
        "pageType": "rich",
        "content": json!([{"type":"paragraph","content":[{"type":"link","href":format!("#/page/{root_b}"),"content":[{"type":"text","text":"to B"}]}]}]).to_string()
      }),
    )
    .await,
  )["page"]["id"]
    .as_str()
    .unwrap()
    .to_string();

  let child = json_body(
    &post_json(
      &fx.router,
      "/api/pages",
      &json!({
        "title": "Child of A",
        "pageType": "markdown",
        "parentId": root_a,
        "content": json!({"version": 1, "markdown": "child preview text"}).to_string()
      }),
    )
    .await,
  )["page"]["id"]
    .as_str()
    .unwrap()
    .to_string();

  // Trashed linker should NOT count toward Root B's backlinkCount or appear in tree.
  let trashed_linker = json_body(
    &post_json(
      &fx.router,
      "/api/pages",
      &json!({
        "title": "Trashed Linker",
        "pageType": "rich",
        "content": json!([{"type":"paragraph","content":[{"type":"link","href":format!("#/page/{root_b}"),"content":[{"type":"text","text":"trashed link"}]}]}]).to_string()
      }),
    )
    .await,
  )["page"]["id"]
    .as_str()
    .unwrap()
    .to_string();
  let del = delete(&fx.router, &format!("/api/pages/{trashed_linker}")).await;
  assert_eq!(del.status, StatusCode::OK);

  // GET /api/pages/tree returns all living pages in one summary call.
  let res = get(&fx.router, "/api/pages/tree").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["total"], 3);
  let pages = body["pages"].as_array().unwrap();
  assert_eq!(pages.len(), 3);

  for item in pages {
    let obj = item.as_object().unwrap();
    assert!(
      !obj.contains_key("content"),
      "tree summary must strictly omit `content`: {obj:?}"
    );
    assert!(
      obj["preview"].is_string(),
      "tree summary must include `preview`"
    );
    assert!(
      obj["backlinkCount"].is_number(),
      "tree summary must include `backlinkCount`"
    );
  }

  let by_id = |id: &str| {
    pages
      .iter()
      .find(|p| p["id"].as_str() == Some(id))
      .expect("page in tree")
  };
  assert_eq!(by_id(&root_b)["backlinkCount"], 1);
  assert_eq!(by_id(&root_b)["preview"], "Root B body");
  assert_eq!(by_id(&root_a)["backlinkCount"], 0);
  assert_eq!(by_id(&child)["parentId"], root_a);
  assert_eq!(by_id(&child)["preview"], "child preview text");

  // GET /api/pages/{id} still returns full PageDocument with both `content` and `preview`.
  let doc_res = get(&fx.router, &format!("/api/pages/{root_b}")).await;
  assert_eq!(doc_res.status, StatusCode::OK);
  let doc = &json_body(&doc_res)["page"];
  assert_eq!(
    doc["content"],
    json!({"version": 1, "markdown": "# Root B body"}).to_string()
  );
  assert_eq!(doc["preview"], "Root B body");

  // Wrong method on /api/pages/tree returns JSON 404 (matching router fallback contract).
  let wrong = post_json(&fx.router, "/api/pages/tree", &json!({})).await;
  assert_eq!(wrong.status, StatusCode::NOT_FOUND);
}
