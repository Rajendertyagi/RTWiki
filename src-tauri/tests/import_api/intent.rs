use super::*;

#[tokio::test]
async fn import_intent_matrix() {
  let fx = make_fixture();

  // HTML -> html page, scripts disabled, warning present.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "page.html",
      "text/html",
      b"<html><script>x</script></html>",
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("html"));
  assert!(body["warnings"].as_array().is_some_and(|warnings| warnings
    .iter()
    .any(|w| w["code"] == json!("html_scripts_disabled"))));
  let page_id = body["page"]["id"].as_str().expect("id");
  let (_, content, _, _) = page_row(&fx.worker, page_id).await.expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(parsed["jsEnabled"], json!(false));

  // Source code -> inert code note with the extension's language.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "solver.py", "text/plain", b"print(1)\n")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("code"));
  let (_, content, _, _) = page_row(&fx.worker, body["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(parsed["language"], json!("python"));
  assert_eq!(parsed["source"], json!("print(1)\n"));

  // CSV -> bounded Markdown table.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "data.csv", "text/csv", b"a,b\n1,2\n")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let (_, content, _, _) = page_row(&fx.worker, res.json()["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert_eq!(
    parsed["markdown"],
    json!("| a | b |\n| --- | --- |\n| 1 | 2 |")
  );

  // File Note intent -> file page referencing the stored attachment.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "source.md", "text/markdown", b"body"),
      text_part("intent", "file-note"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("file"));
  let (_, content, _, _) = page_row(&fx.worker, body["page"]["id"].as_str().expect("id"))
    .await
    .expect("page");
  let parsed: Value = serde_json::from_str(&content).expect("content");
  assert!(parsed["attachmentUrl"]
    .as_str()
    .is_some_and(|url| url.starts_with("/api/attachments/")));

  // PDF with omitted intent defaults to attachment-only.
  let pdf = corpus("sample.pdf");
  let pages_before = scalar(&fx.worker, "SELECT count(*) FROM pages").await;
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "report.pdf", "application/pdf", &pdf)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"], Value::Null);
  assert_eq!(body["provenance"], Value::Null);
  assert_eq!(body["attachment"]["mimeType"], json!("application/pdf"));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM pages").await,
    pages_before
  );

  // PDF with explicit convert -> markdown page plus the lossy warning.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "report.pdf", "application/pdf", &pdf),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"]["pageType"], json!("markdown"));
  assert!(body["warnings"].as_array().is_some_and(|warnings| warnings
    .iter()
    .any(|w| w["code"] == json!("lossy_conversion"))));
  // An image cannot become a note: explicit convert is refused with an
  // actionable message, while the default routes it to an attachment.
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "photo.png", "image/png", REAL_PNG),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{:?}",
    res.json()
  );
  assert_eq!(res.json()["code"], json!("conversion_failed"));
  assert_eq!(
    res.json()["error"],
    json!("Images and media cannot become a note. Choose Document or attachment instead.")
  );

  // Legacy binary Office has no convertible content: convert is refused,
  // the default attachment route accepts it (upload_legacy_office...).
  let legacy = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "old.doc", "application/msword", &legacy),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{:?}",
    res.json()
  );
  assert_eq!(res.json()["code"], json!("conversion_failed"));
  assert_eq!(
    res.json()["error"],
    json!("This document could not be converted into editable content.")
  );

  // ODG: Bun parses the package but yields no Markdown. The default route
  // stores it as an attachment (page null); an explicit convert refuses.
  let odg = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &odg,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["page"], Value::Null);
  assert_eq!(
    body["attachment"]["mimeType"],
    json!("application/vnd.oasis.opendocument.graphics")
  );
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part(
        "file",
        "drawing.odg",
        "application/vnd.oasis.opendocument.graphics",
        &odg,
      ),
      text_part("intent", "convert"),
    ],
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::UNPROCESSABLE_ENTITY,
    "{:?}",
    res.json()
  );
  assert_eq!(res.json()["code"], json!("conversion_failed"));
}

#[tokio::test]
async fn attach_to_existing_page_uses_versioned_save() {
  let fx = make_fixture();
  let target = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Target", "content": "[]"}),
  )
  .await;
  let target_body = target.json();
  let target_id = target_body["page"]["id"].as_str().expect("id").to_string();
  let version = target_body["page"]["version"].as_i64().expect("version");

  // Stale version -> 409 and no attachment left behind.
  let before_attachments = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let items = json!([{"intent": "attach", "targetPageId": target_id, "expectedVersion": 999}]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let stale = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(stale.status, StatusCode::CONFLICT);
  assert_eq!(stale.json()["code"], json!("version_conflict"));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    before_attachments
  );

  // Correct version -> content gains a canonical reference, revision and
  // operation captured, no provenance row.
  let sources_before = scalar(&fx.worker, "SELECT count(*) FROM import_sources").await;
  let items = json!([{"intent": "attach", "targetPageId": target_id, "expectedVersion": version}]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let good = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(good.status, StatusCode::CREATED, "{:?}", good.json());
  assert_eq!(good.json()["pages"], json!([]));
  let (_, content, _, after_version) = page_row(&fx.worker, &target_id).await.expect("page");
  assert!(content.contains("/api/attachments/"));
  assert_eq!(after_version, version + 1);
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    sources_before
  );
  assert_eq!(
    scalar(
      &fx.worker,
      "SELECT count(*) FROM page_revisions WHERE capture_kind = 'before_update'"
    )
    .await,
    1
  );

  // Attaching to an HTML page is a 400 validation error, not a 500, and
  // rolls the attachment write back.
  let html = post_json(
    &fx.router,
    "/api/pages",
    json!({
      "title": "HTML target",
      "pageType": "html",
      "content": json!({"version": 3, "html": "<!DOCTYPE html><html><body>hi</body></html>", "jsEnabled": true}).to_string()
    }),
  )
  .await;
  let html_body = html.json();
  let html_id = html_body["page"]["id"].as_str().expect("id").to_string();
  let html_version = html_body["page"]["version"].as_i64().expect("version");
  let attachments_before = scalar(&fx.worker, "SELECT count(*) FROM attachments").await;
  let items = json!([{
    "intent": "attach",
    "targetPageId": html_id,
    "expectedVersion": html_version
  }]);
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "note.txt", "text/plain", b"attached text"),
      text_part("items", items.to_string()),
    ],
  )
  .await;
  let preview_id = last_preview_id(&preview).await;
  let refused = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(
    refused.status,
    StatusCode::BAD_REQUEST,
    "{:?}",
    refused.json()
  );
  assert_eq!(refused.json()["code"], json!("invalid_field"));
  assert!(refused.json()["error"]
    .as_str()
    .is_some_and(|text| text.contains("notes and Markdown pages")));
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    attachments_before,
    "attachment write rolled back with the failed attach"
  );
}
