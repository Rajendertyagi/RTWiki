use super::*;

#[tokio::test]
async fn import_envelope_refusals() {
  let fx = make_fixture();

  // Wrong media type.
  let res = post_json(&fx.router, "/api/import", json!({})).await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    res.json(),
    json!({"error": "This endpoint accepts a multipart file upload.", "code": "wrong_media_type"})
  );

  // No file part.
  let res = post_multipart(&fx.router, "/api/import", &[text_part("title", "x")]).await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    res.json(),
    json!({"error": "No file was provided.", "code": "no_file"})
  );

  // Invalid field (empty title).
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[
      file_part("file", "note.md", "text/markdown", b"# Note"),
      text_part("title", ""),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(res.json()["code"], json!("invalid_field"));

  // Oversized declared body is refused before reading.
  let request = Request::builder()
    .method(Method::POST)
    .uri(format!("{ORIGIN}/api/import"))
    .header("host", HOST)
    .header("content-type", multipart_content_type())
    .header("content-length", (100 * 1024 * 1024i64 + 1).to_string())
    .body(Body::from(multipart_body(&[file_part(
      "file",
      "note.md",
      "text/markdown",
      b"# Note",
    )])))
    .expect("request");
  let response = timeout(TIMEOUT, fx.router.clone().oneshot(request))
    .await
    .expect("oneshot")
    .expect("response");
  assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
  let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
    .await
    .expect("body");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).expect("json"),
    json!({"error": "That file is too large", "code": "too_large"})
  );
}

// ---------------------------------------------------------------------------
// Attachment Markdown route (parser-dependent)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn markdown_route_converts_documents_and_refuses_legacy_and_unknown() {
  let fx = make_fixture();

  // DOCX.
  let docx = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &docx,
    )],
  )
  .await;
  let docx_id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let md = get(&fx.router, &format!("/api/attachments/{docx_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::OK, "{:?}", md.json());
  let body = md.json();
  assert!(body["markdown"]
    .as_str()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_DOCX")));
  assert_eq!(body["truncated"], json!(false));
  assert_eq!(body["images"].as_array().map(Vec::len), Some(1));

  // PDF.
  let pdf = corpus("sample.pdf");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "report.pdf", "application/pdf", &pdf)],
  )
  .await;
  let pdf_id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let md = get(&fx.router, &format!("/api/attachments/{pdf_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::OK, "{:?}", md.json());
  assert!(md.json()["markdown"]
    .as_str()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_PDF")));

  // Legacy binary Office -> 422 legacy_view_only.
  let legacy = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "old.doc", "application/msword", &legacy)],
  )
  .await;
  let legacy_id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let md = get(
    &fx.router,
    &format!("/api/attachments/{legacy_id}/markdown"),
  )
  .await;
  assert_eq!(md.status, StatusCode::UNPROCESSABLE_ENTITY);
  let body = md.json();
  assert_eq!(body["code"], json!("legacy_view_only"));
  assert_eq!(body["format"], json!("doc"));

  // ODG stores but has no Markdown to convert -> 422 conversion_failed.
  let odg = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &odg,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let odg_id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let md = get(&fx.router, &format!("/api/attachments/{odg_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(md.json()["code"], json!("conversion_failed"));

  // Unknown id -> 404.
  let md = get(
    &fx.router,
    &format!("/api/attachments/{MISSING_UUID}/markdown"),
  )
  .await;
  assert_eq!(md.status, StatusCode::NOT_FOUND);
  assert_eq!(
    md.json(),
    json!({"error": "Not found", "code": "not_found"})
  );

  // An image is not convertible -> 415.
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "photo.png", "image/png", REAL_PNG)],
  )
  .await;
  let image_id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let md = get(&fx.router, &format!("/api/attachments/{image_id}/markdown")).await;
  assert_eq!(md.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    md.json(),
    json!({"error": "Only documents can be converted", "code": "unsupported_media_type"})
  );
}

// ---------------------------------------------------------------------------
// Long-name title clamping, preview/confirm agreement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn long_file_name_title_is_clamped_consistently() {
  let fx = make_fixture();
  let long_name = format!("{}.md", "a".repeat(250));
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      &long_name,
      "text/markdown",
      b"# Long name\n\nBody",
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let title = res.json()["page"]["title"]
    .as_str()
    .expect("title")
    .to_string();
  assert!(title.chars().count() <= 200);
}
