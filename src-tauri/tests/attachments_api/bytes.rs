use super::*;

// ---------------------------------------------------------------------------
// Download / view serving
// ---------------------------------------------------------------------------

#[tokio::test]
async fn download_image_serves_bytes_inline_without_disposition() {
  let fx = make_fixture();
  let png: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-bytes";
  seed_attachment(
    &fx.worker,
    "img1",
    "image/png",
    "image",
    None,
    Some("d.png"),
    Some(png),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/img1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, png, "bytes exact");
  assert_eq!(header_str(&res, "content-type"), Some("image/png"));
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
  assert_eq!(header_str(&res, "etag"), Some("\"img1\""));
  assert_eq!(
    header_str(&res, "content-length"),
    Some(png.len().to_string().as_str())
  );
  assert_eq!(
    header_str(&res, "content-disposition"),
    None,
    "images are not downloads"
  );
  assert_eq!(
    header_str(&res, "content-security-policy"),
    None,
    "no document CSP on an image (main app sends none, ADR-046)"
  );
}

#[tokio::test]
async fn download_document_is_forced_with_blocking_csp() {
  let fx = make_fixture();
  let pdf: &[u8] = b"%PDF-1.4 fake lecture bytes";
  seed_attachment(
    &fx.worker,
    "doc1",
    "application/pdf",
    "document",
    Some("lecture text"),
    Some("lecture.pdf"),
    Some(pdf),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, pdf);
  assert_eq!(header_str(&res, "content-type"), Some("application/pdf"));
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("attachment;"), "{disposition}");
  assert!(
    disposition.contains("filename*=UTF-8''lecture.pdf"),
    "{disposition}"
  );
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some(DOCUMENT_CSP)
  );
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
  assert_eq!(header_str(&res, "etag"), Some("\"doc1\""));
}

#[tokio::test]
async fn view_document_is_inline_with_same_csp() {
  let fx = make_fixture();
  let pdf: &[u8] = b"%PDF-1.4 viewable";
  seed_attachment(
    &fx.worker,
    "doc2",
    "application/pdf",
    "document",
    None,
    Some("lecture.pdf"),
    Some(pdf),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc2/view").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, pdf);
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("inline;"), "{disposition}");
  assert!(
    disposition.contains("filename*=UTF-8''lecture.pdf"),
    "{disposition}"
  );
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some(DOCUMENT_CSP)
  );
  assert_eq!(header_str(&res, "cache-control"), Some("private, no-cache"));
}

#[tokio::test]
async fn view_refuses_images_signatureless_and_legacy_office() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "img1",
    "image/png",
    "image",
    None,
    Some("p.png"),
    Some(b"png"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "txt1",
    "text/plain",
    "document",
    Some("notes"),
    Some("n.txt"),
    Some(b"notes"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "doc1",
    "application/msword",
    "document",
    None,
    Some("old.doc"),
    Some(b"ole"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  // Image: 400 Not a document.
  let res = get(&fx.router, "/api/attachments/img1/view").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not a document", "code": "invalid_request"})
  );

  // Signature-less: bytes download as forced attachment, view refuses 404.
  let res = get(&fx.router, "/api/attachments/txt1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, b"notes");
  let disposition = header_str(&res, "content-disposition").expect("disposition");
  assert!(disposition.starts_with("attachment;"), "{disposition}");
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some(DOCUMENT_CSP)
  );
  let res = get(&fx.router, "/api/attachments/txt1/view").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // Legacy Office: download 200, view 404.
  let res = get(&fx.router, "/api/attachments/doc1").await;
  assert_eq!(res.status, StatusCode::OK);
  let res = get(&fx.router, "/api/attachments/doc1/view").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn legacy_null_data_rows_404_on_bytes_but_text_survives() {
  let fx = make_fixture();
  // Legacy signature-less row (ADR-023): bytes discarded, bytes_stored 0.
  seed_attachment(
    &fx.worker,
    "legacy1",
    "text/plain",
    "document",
    Some("old extracted text"),
    Some("old.txt"),
    None,
    0,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  // Never-migrated row: claims bytes (bytes_stored 1) but data is NULL.
  seed_attachment(
    &fx.worker,
    "legacy2",
    "application/pdf",
    "document",
    Some("pdf text"),
    Some("p.pdf"),
    None,
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  for id in ["legacy1", "legacy2"] {
    let res = get(&fx.router, &format!("/api/attachments/{id}")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "download {id}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Not found", "code": "not_found"})
    );
    let res = get(&fx.router, &format!("/api/attachments/{id}/view")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "view {id}");
  }

  // /text never consults the bytes in Bun: extracted text still answers.
  let res = get(&fx.router, "/api/attachments/legacy1/text").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(json_body(&res)["text"], json!("old extracted text"));
}

#[tokio::test]
async fn missing_and_trashed_ids_404_everywhere() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "gone1",
    "image/png",
    "image",
    None,
    Some("g.png"),
    Some(b"png"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  for path in [
    "/api/attachments/nope",
    "/api/attachments/nope/view",
    "/api/attachments/nope/text",
    "/api/attachments/gone1",
    "/api/attachments/gone1/view",
    "/api/attachments/gone1/text",
  ] {
    let res = get(&fx.router, path).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}");
    assert_eq!(
      json_body(&res),
      json!({"error": "Not found", "code": "not_found"}),
      "{path}"
    );
  }
}

#[tokio::test]
async fn zero_length_blob_serves_empty_body_with_zero_length() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "empty1",
    "image/png",
    "image",
    None,
    Some("empty.png"),
    Some(b""),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/empty1").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(header_str(&res, "content-length"), Some("0"));
  assert!(
    res.body.is_empty(),
    "a zero-length BLOB streams no slices and closes immediately"
  );
}

// ---------------------------------------------------------------------------
// Text endpoint
// ---------------------------------------------------------------------------

#[tokio::test]
async fn text_endpoint_contract() {
  let fx = make_fixture();
  seed_attachment(
    &fx.worker,
    "doc1",
    "application/pdf",
    "document",
    Some("cell biology notes"),
    Some("secret-name.pdf"),
    Some(b"%PDF"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "img1",
    "image/png",
    "image",
    None,
    Some("a.png"),
    Some(b"png"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  seed_attachment(
    &fx.worker,
    "leg1",
    "application/msword",
    "document",
    None,
    Some("old.doc"),
    Some(b"ole"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;

  let res = get(&fx.router, "/api/attachments/doc1/text").await;
  assert_eq!(res.status, StatusCode::OK);
  let body = json_body(&res);
  let mut keys: Vec<&str> = body
    .as_object()
    .expect("body")
    .keys()
    .map(String::as_str)
    .collect();
  keys.sort();
  assert_eq!(keys, ["extracted", "format", "kind", "text"]);
  assert_eq!(body["text"], json!("cell biology notes"));
  assert_eq!(body["kind"], json!("document"));
  assert_eq!(body["format"], json!("pdf"));
  assert_eq!(body["extracted"], json!(true));
  assert!(
    body.get("originalName").is_none(),
    "no filename leak: {body}"
  );

  let res = get(&fx.router, "/api/attachments/img1/text").await;
  let body = json_body(&res);
  assert_eq!(body["kind"], json!("image"));
  assert_eq!(body["text"], json!(""));
  assert_eq!(body["format"], Value::Null);
  assert_eq!(body["extracted"], json!(false));

  let res = get(&fx.router, "/api/attachments/leg1/text").await;
  let body = json_body(&res);
  assert_eq!(body["format"], json!("doc"));
  assert_eq!(body["extracted"], json!(false));
}
