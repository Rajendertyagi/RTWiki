use super::*;

// ---------------------------------------------------------------------------
// File Note revision
// ---------------------------------------------------------------------------

#[tokio::test]
async fn file_note_revision_is_atomic() {
  let fx = make_fixture();
  // Create a File Note through the import pipeline.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "first.txt", "text/plain", b"first words"),
      text_part("intent", "file-note"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let page_id = body["page"]["id"].as_str().expect("id").to_string();
  let version = body["page"]["version"].as_i64().expect("version");

  let revision_parts = |expected_version: i64| {
    vec![
      file_part("file", "second.txt", "text/plain", b"second words"),
      text_part("pageId", page_id.clone()),
      text_part("expectedVersion", expected_version.to_string()),
      text_part("displayName", "second.txt"),
      text_part("detectedFormat", "text/plain"),
    ]
  };

  // Stale version -> 409, nothing written.
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let before_revisions = scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await;
  let stale = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &revision_parts(version + 99),
  )
  .await;
  assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.json());
  assert_eq!(stale.json()["code"], json!("version_conflict"));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions
  );

  // Success -> one attachment, one revision, one operation, version bump.
  let good = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &revision_parts(version),
  )
  .await;
  assert_eq!(good.status, StatusCode::OK, "{:?}", good.json());
  let good_body = good.json();
  assert!(good_body["attachmentId"].is_string());
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments + 1
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions + 1
  );
  let (_, _, _, new_version) = page_row(&fx.worker, &page_id).await.expect("page");
  assert_eq!(new_version, version + 1);

  // A revision on a non-Document page is a 400 validation error.
  let markdown = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Not a document", "pageType": "markdown", "content": json!({"version": 1, "markdown": "# hi"}).to_string()}),
  )
  .await;
  let markdown_id = markdown.json()["page"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let markdown_version = markdown.json()["page"]["version"]
    .as_i64()
    .expect("version");
  let res = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &[
      file_part("file", "second.txt", "text/plain", b"second words"),
      text_part("pageId", markdown_id),
      text_part("expectedVersion", markdown_version.to_string()),
      text_part("displayName", "second.txt"),
      text_part("detectedFormat", "text/plain"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST, "{:?}", res.json());
  assert_eq!(res.json()["code"], json!("invalid_field"));
  assert!(res.json()["error"]
    .as_str()
    .is_some_and(|text| text.contains("Document")));
}

// ---------------------------------------------------------------------------
// Refusals and limits
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_text_too_long_and_parent_missing() {
  let fx = make_fixture();
  let over_limit = format!("# Long\n\n{}", "x".repeat(100_001));
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "huge.md",
      "text/markdown",
      over_limit.as_bytes(),
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
  let body = res.json();
  assert_eq!(body["code"], json!("text_too_long"));
  assert!(body["error"]
    .as_str()
    .is_some_and(|text| text.contains("100,000")));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);

  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "note.md", "text/markdown", b"# Note"),
      text_part("parentId", MISSING_UUID),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{:?}", res.json());
  assert_eq!(
    res.json(),
    json!({"error": "Parent page not found", "code": "parent_not_found"})
  );
}
