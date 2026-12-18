use super::*;

// ---------------------------------------------------------------------------
// Import (POST /api/import) happy paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_single_markdown_creates_page_attachment_provenance_and_search() {
  let fx = make_fixture();
  let source = "# Photosynthesis\n\nLight becomes sugar.";
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "note.md",
      "text/markdown",
      source.as_bytes(),
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["title"], json!("note"));
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert_eq!(body["provenance"]["sourceKind"], json!("file"));
  assert_eq!(body["provenance"]["originalName"], json!("note.md"));
  assert_eq!(body["provenance"]["pageId"], body["page"]["id"]);
  assert_eq!(body["attachment"]["mimeType"], json!("text/markdown"));
  assert_eq!(body["warnings"], json!([]));

  let page_id = body["page"]["id"].as_str().expect("page id");
  let (page_type, content, _, _) = page_row(&fx.worker, page_id).await.expect("page");
  assert_eq!(page_type, "markdown");
  let parsed: Value = serde_json::from_str(&content).expect("canonical content");
  assert_eq!(parsed["version"], json!(1));
  assert_eq!(parsed["markdown"], json!(source));
  assert_eq!(
    scalar(
      &fx.worker,
      "SELECT count(*) FROM search_index WHERE page_id = (SELECT id FROM pages LIMIT 1)"
    )
    .await,
    1
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    1
  );
}

#[tokio::test]
async fn import_multi_file_preview_then_confirm() {
  let fx = make_fixture();
  let before_pages = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;

  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "one.md", "text/markdown", b"# One\n\nFirst note."),
      file_part("file", "two.md", "text/markdown", b"# Two\n\nSecond note."),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_body = preview.json();
  assert_eq!(preview_body["pages"].as_array().map(Vec::len), Some(2));
  assert_eq!(preview_body["pages"][0]["title"], json!("one"));
  assert_eq!(preview_body["pages"][1]["title"], json!("two"));
  assert_eq!(preview_body["pages"][0]["pageType"], json!("markdown"));
  assert_eq!(preview_body["pages"][0]["intent"], json!("convert"));
  assert_eq!(preview_body["pages"][0]["targetType"], json!("markdown"));
  // Preview writes nothing.
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM pages").await,
    before_pages
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );

  let preview_id = preview_body["previewId"].as_str().expect("preview id");
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CREATED, "{:?}", confirm.json());
  let confirmed = confirm.json();
  assert_eq!(confirmed["pages"].as_array().map(Vec::len), Some(2));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM pages").await,
    before_pages + 2
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments + 2
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    2
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM search_index").await,
    2
  );
}

#[tokio::test]
async fn confirm_returns_pages_in_commit_order() {
  let fx = make_fixture();
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "alpha.md", "text/markdown", b"# Alpha"),
      file_part("file", "beta.md", "text/markdown", b"# Beta"),
      file_part("file", "gamma.md", "text/markdown", b"# Gamma"),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_id = last_preview_id(&preview).await;
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CREATED, "{:?}", confirm.json());
  let titles: Vec<String> = confirm.json()["pages"]
    .as_array()
    .expect("pages")
    .iter()
    .map(|page| page["title"].as_str().unwrap_or_default().to_string())
    .collect();
  // The batched readback preserves commit (submission) order.
  assert_eq!(titles, vec!["alpha", "beta", "gamma"]);
}

#[tokio::test]
async fn confirm_readback_skips_items_without_a_page() {
  let fx = make_fixture();
  let target = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Attach target", "content": "[]"}),
  )
  .await;
  assert_eq!(target.status, StatusCode::CREATED);
  let target_id = target.json()["page"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let items = json!([{}, {"intent": "attach", "targetPageId": target_id}]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.md", "text/markdown", b"# Note"),
      file_part("file", "extra.txt", "text/plain", b"extra text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_id = last_preview_id(&preview).await;
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CREATED, "{:?}", confirm.json());
  let pages = confirm.json();
  let pages = pages["pages"].as_array().expect("pages");
  // The attach item has no page id: it is skipped, exactly as before.
  assert_eq!(pages.len(), 1);
  assert_eq!(pages[0]["title"], json!("note"));
}

#[tokio::test]
async fn discard_preview_releases_it_and_confirm_then_fails() {
  let fx = make_fixture();
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part(
      "file",
      "discard.md",
      "text/markdown",
      b"# Discard",
    )],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;

  let discard = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
  assert_eq!(discard.status, StatusCode::OK);
  assert_eq!(discard.json(), json!({"ok": true}));
  // Idempotent.
  let again = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
  assert_eq!(again.status, StatusCode::OK);

  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    confirm.json(),
    json!({"error": "This preview has expired. Preview the file again.", "code": "invalid_field"})
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
}

#[tokio::test]
async fn confirm_with_unknown_preview_is_400() {
  let fx = make_fixture();
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": MISSING_UUID}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::BAD_REQUEST);
  assert_eq!(confirm.json()["code"], json!("invalid_field"));
}

#[tokio::test]
async fn multi_file_confirm_rolls_back_everything_on_one_failure() {
  let fx = make_fixture();
  // A rich target page the second item attaches to with a stale version.
  let target = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Atomic target", "content": "[]"}),
  )
  .await;
  assert_eq!(target.status, StatusCode::CREATED);
  let target_id = target.json()["page"]["id"]
    .as_str()
    .expect("id")
    .to_string();

  let before_pages = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let before_sources = scalar(&fx.worker, "SELECT count(*) FROM import_sources").await;
  let before_revisions = scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await;
  let before_operations = scalar(&fx.worker, "SELECT count(*) FROM operation_log").await;

  let items = json!([
    {},
    {"intent": "attach", "targetPageId": target_id, "expectedVersion": 999}
  ]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "a.md", "text/markdown", b"# A"),
      file_part("file", "b.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_id = last_preview_id(&preview).await;

  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::CONFLICT, "{:?}", confirm.json());
  assert_eq!(confirm.json()["code"], json!("version_conflict"));

  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM pages").await,
    before_pages
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    before_sources
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
    before_revisions
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM operation_log").await,
    before_operations
  );
}

#[tokio::test]
async fn paste_and_api_sources_are_refused() {
  let fx = make_fixture();
  for kind in ["paste", "api"] {
    let res = post_multipart(
      &fx.router,
      "/api/import",
      &[
        file_part("file", "x.md", "text/markdown", b"# x"),
        text_part("source", json!({"kind": kind}).to_string()),
      ],
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{kind}");
    assert_eq!(
      res.json(),
      json!({"error": "This import source is not supported.", "code": "unsupported_source"}),
      "{kind}"
    );

    let preview = post_multipart(
      &fx.router,
      "/api/import/preview",
      &[
        file_part("file", "x.md", "text/markdown", b"# x"),
        text_part("source", json!({"kind": kind}).to_string()),
      ],
    )
    .await;
    assert_eq!(preview.status, StatusCode::BAD_REQUEST, "{kind}");
    assert_eq!(preview.json()["code"], json!("unsupported_source"));
  }
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    0
  );
}

#[tokio::test]
async fn rtwiki_zip_is_not_a_package_import() {
  let fx = make_fixture();
  // A plain zip (the `.rtwiki.zip` note-package form is not implemented):
  // the shared pipeline refuses it as an unreadable container and creates
  // no page or attachment.
  let zip = {
    let mut bytes: Vec<u8> = Vec::new();
    // Minimal stored ZIP with one entry.
    let name = b"note.json";
    let data = b"{}";
    let local_offset = 0u32;
    bytes.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(data);
    let cd_offset = bytes.len() as u32;
    bytes.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&local_offset.to_le_bytes());
    bytes.extend_from_slice(name);
    let cd_size = bytes.len() as u32 - cd_offset;
    bytes.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&cd_size.to_le_bytes());
    bytes.extend_from_slice(&cd_offset.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
  };
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "backup.rtwiki.zip",
      "application/zip",
      &zip,
    )],
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{:?}",
    res.json()
  );
  assert_eq!(
    res.json(),
    json!({"error": "That document could not be opened.", "code": "extract_failed"})
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    0
  );
}

// ---------------------------------------------------------------------------
// Intent matrix
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_docx_conversion_stores_extracted_images() {
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part(
        "file",
        "notes.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        &bytes,
      ),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  // Primary attachment plus the one embedded image, both committed.
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    2
  );
  assert_eq!(
    scalar(
      &fx.worker,
      "SELECT count(*) FROM attachments WHERE kind = 'image'"
    )
    .await,
    1
  );
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 1);
}

#[tokio::test]
async fn preview_with_more_than_fifty_files_is_refused() {
  let fx = make_fixture();
  let parts: Vec<Part> = (0..51)
    .map(|index| {
      file_part(
        "file",
        &format!("f{index}.md"),
        "text/markdown",
        format!("# {index}").as_bytes(),
      )
    })
    .collect();
  let res = post_multipart(&fx.router, "/api/import/preview", &parts).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  let body = res.json();
  assert_eq!(body["code"], json!("invalid_field"));
  assert!(body["error"]
    .as_str()
    .is_some_and(|text| text.contains("50")));
  assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM pages").await, 0);
}

#[tokio::test]
async fn preview_preserves_file_order_and_keeps_markdown_in_the_response() {
  let fx = make_fixture();
  let parts: Vec<Part> = (0..3)
    .map(|index| {
      file_part(
        "file",
        &format!("f{index}.md"),
        "text/markdown",
        format!("# {index}").as_bytes(),
      )
    })
    .collect();
  let res = post_multipart(&fx.router, "/api/import/preview", &parts).await;
  assert_eq!(res.status, StatusCode::OK, "{:?}", res.json());
  let body = res.json();
  let pages = body["pages"].as_array().expect("pages");
  let titles: Vec<&str> = pages
    .iter()
    .map(|page| page["title"].as_str().expect("title"))
    .collect();
  // Two preparations run at a time but results keep submission order.
  assert_eq!(titles, vec!["f0", "f1", "f2"]);
  // The Markdown is in the response even though the stored preview drops it.
  assert_eq!(pages[1]["markdown"], json!("# 1"));
}
