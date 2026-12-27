use super::*;

// ---------------------------------------------------------------------------
// Living list (pagination, order, AI summary shape)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn living_list_paginates_newest_first_and_refuses_bad_windows() {
  let fx = make_fixture();
  for (id, created) in [
    ("att-old", "2026-01-01T00:00:00.000Z"),
    ("att-mid", "2026-02-01T00:00:00.000Z"),
    ("att-new", "2026-03-01T00:00:00.000Z"),
  ] {
    seed_attachment(
      &fx.worker,
      id,
      "image/png",
      "image",
      None,
      Some("p.png"),
      Some(b"png"),
      1,
      None,
      created,
    )
    .await;
  }
  seed_attachment(
    &fx.worker,
    "att-trashed",
    "image/png",
    "image",
    None,
    Some("t.png"),
    Some(b"png"),
    1,
    Some("2026-04-01T00:00:00.000Z"),
    "2026-04-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = json_body(&res);
  assert_eq!(
    body["total"],
    json!(3),
    "trashed excluded from total: {body}"
  );
  let ids: Vec<&str> = body["attachments"]
    .as_array()
    .expect("attachments")
    .iter()
    .map(|a| a["id"].as_str().expect("id"))
    .collect();
  assert_eq!(
    ids,
    ["att-new", "att-mid", "att-old"],
    "created_at DESC: {body}"
  );
  // AI summary shape: exactly the six metadata fields, no text leak.
  let first = &body["attachments"][0];
  let mut keys: Vec<&str> = first
    .as_object()
    .expect("summary")
    .keys()
    .map(String::as_str)
    .collect();
  keys.sort();
  assert_eq!(
    keys,
    [
      "byteSize",
      "hasExtractedText",
      "id",
      "kind",
      "mimeType",
      "originalName"
    ]
  );
  assert_eq!(first["hasExtractedText"], json!(false));

  let res = get(&fx.router, "/api/attachments?limit=1&offset=0").await;
  let first_page = json_body(&res);
  assert_eq!(first_page["attachments"].as_array().expect("page").len(), 1);
  assert_eq!(first_page["attachments"][0]["id"], json!("att-new"));
  assert_eq!(first_page["total"], json!(3));
  let res = get(&fx.router, "/api/attachments?limit=1&offset=1").await;
  let second_page = json_body(&res);
  assert_eq!(second_page["attachments"][0]["id"], json!("att-mid"));

  for query in [
    "limit=0",
    "limit=101",
    "limit=abc",
    "offset=-1",
    "offset=1.5",
  ] {
    let res = get(&fx.router, &format!("/api/attachments?{query}")).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{query}");
    assert_eq!(
      json_body(&res),
      json!({"error": PAGINATION_MESSAGE, "code": "invalid_request"}),
      "{query}"
    );
  }
}

#[tokio::test]
async fn living_list_query_parsing_matches_url_search_params() {
  // The living list parses its window through the one shared
  // `http::query::query_first` (Hono `c.req.query` semantics): first value
  // wins, `+` decodes to a space, percent escapes decode (keys included)
  // and malformed escapes stay literal.
  let fx = make_fixture();
  for (id, created) in [
    ("att-old", "2026-01-01T00:00:00.000Z"),
    ("att-new", "2026-02-01T00:00:00.000Z"),
  ] {
    seed_attachment(
      &fx.worker,
      id,
      "image/png",
      "image",
      None,
      Some("p.png"),
      Some(b"png"),
      1,
      None,
      created,
    )
    .await;
  }

  // Percent-encoded value: `%31` is `1`.
  let res = get(&fx.router, "/api/attachments?limit=%31&offset=0").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res)["attachments"].as_array().unwrap().len(), 1);
  // The key is decoded as well (`li%6Dit` is `limit`): without the decode the
  // unknown key would take the default window and return both rows.
  let res = get(&fx.router, "/api/attachments?li%6Dit=1").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  assert_eq!(json_body(&res)["attachments"].as_array().unwrap().len(), 1);
  // `+` is a space, which `js_number` trims: a leading or trailing `+` is the
  // one-row window (a raw `1+` would parse as NaN and be refused).
  for query in ["limit=+1", "limit=1+"] {
    let res = get(&fx.router, &format!("/api/attachments?{query}")).await;
    assert_eq!(
      res.status,
      StatusCode::OK,
      "{query}: {}",
      String::from_utf8_lossy(&res.body)
    );
    assert_eq!(
      json_body(&res)["attachments"].as_array().unwrap().len(),
      1,
      "{query}"
    );
  }
  // First value wins: a later invalid value is ignored...
  let res = get(&fx.router, "/api/attachments?limit=1&limit=0").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  // ...and a later valid value cannot rescue a leading invalid one.
  let res = get(&fx.router, "/api/attachments?limit=0&limit=1").await;
  assert_eq!(
    res.status,
    StatusCode::BAD_REQUEST,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  // A malformed escape stays literal: `2%` is not the number 2.
  let res = get(&fx.router, "/api/attachments?limit=2%").await;
  assert_eq!(
    res.status,
    StatusCode::BAD_REQUEST,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  // Sanity: the same window without the stray `%` passes.
  let res = get(&fx.router, "/api/attachments?limit=2").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
}

#[tokio::test]
async fn trash_list_contains_only_trashed_with_response_shape() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "att-live",
    "image/png",
    "image",
    None,
    Some("live.png"),
    Some(b"x"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "att-dead",
    "text/plain",
    "document",
    Some("extracted words"),
    Some("notes.txt"),
    Some(b"hello"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-15T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/trash").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  assert_eq!(body["total"], json!(1));
  let entry = &body["attachments"][0];
  assert_eq!(entry["id"], json!("att-dead"));
  assert_eq!(entry["url"], json!("/api/attachments/att-dead"));
  assert_eq!(entry["mimeType"], json!("text/plain"));
  assert_eq!(entry["kind"], json!("document"));
  assert_eq!(entry["signatureless"], json!(true));
  assert_eq!(entry["originalName"], json!("notes.txt"));
  assert_eq!(entry["deletedAt"], json!("2026-02-01T00:00:00.000Z"));
  let mut keys: Vec<&str> = entry
    .as_object()
    .expect("entry")
    .keys()
    .map(String::as_str)
    .collect();
  keys.sort();
  assert_eq!(
    keys,
    [
      "byteSize",
      "deletedAt",
      "id",
      "kind",
      "mimeType",
      "originalName",
      "signatureless",
      "url"
    ]
  );
}

// ---------------------------------------------------------------------------
// Page-attachments list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn page_attachments_list_in_reference_order() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "att1",
    "image/png",
    "image",
    None,
    Some("one.png"),
    Some(b"1"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "att2",
    "application/pdf",
    "document",
    Some("two text"),
    Some("two.pdf"),
    Some(b"22"),
    1,
    None,
    "2026-01-02T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "att3",
    "image/png",
    "image",
    None,
    Some("three.png"),
    Some(b"333"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-03T00:00:00.000Z",
  )
  .await;
  // Reference order att2, att1, att2 (dup), att3 (trashed), missing.
  seed_page(
    &fx.worker,
    "page1",
    &page_content_referencing(&["att2", "att1", "att2", "att3", "att-missing"]),
    None,
  )
  .await;
  seed_page(&fx.worker, "page-empty", "[]", None).await;
  seed_page(
    &fx.worker,
    "page-trashed",
    &page_content_referencing(&["att1"]),
    Some("2026-03-01T00:00:00.000Z"),
  )
  .await;

  let res = get(&fx.router, "/api/pages/page1/attachments").await;
  assert_eq!(
    res.status,
    StatusCode::OK,
    "{}",
    String::from_utf8_lossy(&res.body)
  );
  let body = json_body(&res);
  assert_eq!(body["total"], json!(2));
  let ids: Vec<&str> = body["attachments"]
    .as_array()
    .expect("attachments")
    .iter()
    .map(|a| a["id"].as_str().expect("id"))
    .collect();
  assert_eq!(
    ids,
    ["att2", "att1"],
    "reference order, trashed/missing skipped: {body}"
  );
  assert_eq!(body["attachments"][0]["hasExtractedText"], json!(true));
  assert_eq!(body["attachments"][1]["hasExtractedText"], json!(false));

  let res = get(&fx.router, "/api/pages/page-empty/attachments").await;
  assert_eq!(json_body(&res), json!({"attachments": [], "total": 0}));

  for page in ["page-missing", "page-trashed"] {
    let res = get(&fx.router, &format!("/api/pages/{page}/attachments")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{page}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Page not found", "code": "not_found"}),
      "{page}"
    );
  }
}
