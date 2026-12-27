use super::*;

// ---------------------------------------------------------------------------
// Upload (POST /api/attachments)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn upload_docx_stores_bytes_text_and_metadata() {
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let attachment = &body["attachment"];
  assert_eq!(attachment["kind"], json!("document"));
  assert_eq!(attachment["signatureless"], json!(false));
  assert_eq!(attachment["byteSize"], json!(bytes.len()));
  assert_eq!(attachment["originalName"], json!("notes.docx"));
  let id = attachment["id"].as_str().expect("id").to_string();

  let (mime, kind, extracted, name, checksum, data_len) = attachment_snapshot(&fx.worker, &id)
    .await
    .expect("stored row");
  assert!(mime.contains("wordprocessingml"));
  assert_eq!(kind, "document");
  assert!(extracted.as_deref().is_some_and(|text| !text.is_empty()));
  assert_eq!(name.as_deref(), Some("notes.docx"));
  assert_eq!(checksum.as_deref().map(str::len), Some(32));
  assert_eq!(data_len, Some(bytes.len() as i64));

  // The stored bytes are served back verbatim as a forced download.
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, bytes);
  assert!(served
    .header("content-disposition")
    .is_some_and(|value| value.starts_with("attachment;")));
}

#[tokio::test]
async fn upload_pdf_stores_bytes_and_text() {
  let fx = make_fixture();
  let bytes = corpus("sample.pdf");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "report.pdf", "application/pdf", &bytes)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["mimeType"], json!("application/pdf"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert!(extracted
    .as_deref()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_PDF")));
}

#[tokio::test]
async fn upload_signatureless_formats_store_text_and_mark_document() {
  let fx = make_fixture();
  let cases: [(&str, &str, &[u8], &str); 4] = [
    ("notes.txt", "text/plain", b"plain words", "plain words"),
    ("notes.md", "text/markdown", b"# heading", "# heading"),
    ("page.html", "text/html", b"<p>hi</p>", "<p>hi</p>"),
    ("data.csv", "text/csv", b"a,b\n1,2\n", "a,b"),
  ];
  for (filename, mime, bytes, needle) in cases {
    let res = post_multipart(
      &fx.router,
      "/api/attachments",
      &[file_part("file", filename, mime, bytes)],
    )
    .await;
    assert_eq!(
      res.status,
      StatusCode::CREATED,
      "{filename}: {:?}",
      res.json()
    );
    let body = res.json();
    assert_eq!(
      body["attachment"]["signatureless"],
      json!(true),
      "{filename}"
    );
    assert_eq!(body["attachment"]["kind"], json!("document"), "{filename}");
    let id = body["attachment"]["id"].as_str().expect("id").to_string();
    let (_, _, extracted, _, _, data_len) =
      attachment_snapshot(&fx.worker, &id).await.expect("row");
    assert!(
      extracted
        .as_deref()
        .is_some_and(|text| text.contains(needle)),
      "{filename}: {extracted:?}"
    );
    // ADR-023: new signature-less imports store their original bytes.
    assert_eq!(data_len, Some(bytes.len() as i64), "{filename}");
  }
}

#[tokio::test]
async fn signatureless_bytes_stay_downloadable_as_forced_download() {
  let fx = make_fixture();
  let bytes = b"downloadable text bytes";
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "note.txt", "text/plain", bytes)],
  )
  .await;
  let id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, bytes.to_vec());
  assert!(served
    .header("content-disposition")
    .is_some_and(|value| value.starts_with("attachment;")));
  // The inline view route deliberately refuses signature-less bytes.
  let view = get(&fx.router, &format!("/api/attachments/{id}/view")).await;
  assert_eq!(view.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn upload_image_stores_detected_type() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "diagram.png", "image/png", REAL_PNG)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("image"));
  assert_eq!(body["attachment"]["mimeType"], json!("image/png"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, REAL_PNG.to_vec());
  // Images are served inline from the download route: no disposition.
  assert!(served.header("content-disposition").is_none());
}

#[tokio::test]
async fn upload_oversized_image_is_refused_from_the_header() {
  let fx = make_fixture();
  // A structurally valid PNG whose IHDR declares 20,000 x 20,000 (400 MP):
  // refused from the header alone, no decode.
  let mut oversized = REAL_PNG.to_vec();
  oversized[16..20].copy_from_slice(&20_000u32.to_be_bytes());
  oversized[20..24].copy_from_slice(&20_000u32.to_be_bytes());
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "huge.png", "image/png", &oversized)],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(res.json()["code"], json!("too_many_pixels"));
  assert_eq!(
    res.json()["error"],
    json!("Image is larger than the 50 megapixel limit.")
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    0
  );
}

#[tokio::test]
async fn upload_over_long_text_is_accepted_with_capped_search_text() {
  let fx = make_fixture();
  // The attachment path stores every byte and caps only search text; the page
  // path refuses instead (import_text_too_long_and_parent_missing).
  let long = "x".repeat(100_001);
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "long.txt", "text/plain", long.as_bytes())],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let (_, _, extracted, _, _, data_len) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  let extracted = extracted.expect("text");
  assert_eq!(extracted.encode_utf16().count(), 100_000);
  assert_eq!(data_len, Some(100_001), "every byte is stored");
}

#[tokio::test]
async fn upload_over_limit_is_413_before_buffering() {
  let fx = make_fixture();
  // An honest oversized Content-Length is refused without reading 100 MB:
  // the multipart body itself is tiny.
  let request = Request::builder()
    .method(Method::POST)
    .uri(format!("{ORIGIN}/api/attachments"))
    .header("host", HOST)
    .header("content-type", multipart_content_type())
    .header("content-length", (100 * 1024 * 1024i64 + 1).to_string())
    .body(Body::from(multipart_body(&[file_part(
      "file",
      "small.png",
      "image/png",
      REAL_PNG,
    )])))
    .expect("build request");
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
    json!({"error": "That file is too large", "code": "payload_too_large"})
  );
}

#[tokio::test]
async fn upload_unsupported_and_encrypted_refusals() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "thing.bin",
      "application/octet-stream",
      &[1, 2, 3, 4, 5],
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  let body = res.json();
  assert_eq!(body["code"], json!("unsupported_type"));
  assert!(body["error"]
    .as_str()
    .is_some_and(|text| text.contains("not supported")));

  let encrypted = corpus("encrypted.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "locked.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &encrypted,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(res.json()["code"], json!("password_protected"));
  assert_eq!(
    res.json()["error"],
    json!("This file is password-protected. Remove the password and try again.")
  );
}

#[tokio::test]
async fn upload_legacy_office_is_accepted_view_only() {
  let fx = make_fixture();
  let bytes = corpus("legacy.doc");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "old.doc", "application/msword", &bytes)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("document"));
  assert_eq!(body["attachment"]["mimeType"], json!("application/msword"));
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert_eq!(
    extracted.as_deref(),
    Some(""),
    "view-only, no extracted text"
  );
}

#[tokio::test]
async fn upload_odg_stores_bytes_with_empty_text() {
  // Bun parity: ODG detection succeeds (empty search text, no Markdown), so
  // the attachment route stores it; conversion refuses it elsewhere.
  let fx = make_fixture();
  let bytes = corpus("sample.odg");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "drawing.odg",
      "application/vnd.oasis.opendocument.graphics",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  assert_eq!(body["attachment"]["kind"], json!("document"));
  assert_eq!(
    body["attachment"]["mimeType"],
    json!("application/vnd.oasis.opendocument.graphics")
  );
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let (_, _, extracted, _, _, data_len) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert_eq!(
    extracted.as_deref(),
    Some(""),
    "Bun stores empty search text"
  );
  assert_eq!(data_len, Some(bytes.len() as i64), "bytes are kept");
}

#[tokio::test]
async fn upload_empty_file_is_400_empty() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "empty.png", "image/png", b"")],
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    res.json(),
    json!({"error": "That file is empty", "code": "empty"})
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    0
  );
}

#[tokio::test]
async fn upload_traversal_filename_is_cleaned_data() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "../../../etc/passwd",
      "image/png",
      REAL_PNG,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let body = res.json();
  let name = body["attachment"]["originalName"].as_str().expect("name");
  assert!(!name.contains('/'), "{name}");
  assert!(!name.contains('\\'), "{name}");
  let id = body["attachment"]["id"].as_str().expect("id").to_string();
  let served = get(&fx.router, &format!("/api/attachments/{id}")).await;
  assert_eq!(served.status, StatusCode::OK);
  assert_eq!(served.body, REAL_PNG.to_vec());
}

#[tokio::test]
async fn attachment_only_docx_stores_text_without_extracted_images() {
  // The attachment-only route discards Markdown and images, so the parser is
  // told not to produce them: one stored attachment (the file itself), no
  // image attachments, search text still extracted.
  let fx = make_fixture();
  let bytes = corpus("sample.docx");
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part(
      "file",
      "notes.docx",
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      &bytes,
    )],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM attachments").await,
    1
  );
  assert_eq!(
    scalar(
      &fx.worker,
      "SELECT count(*) FROM attachments WHERE kind = 'image'"
    )
    .await,
    0
  );
  let id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let (_, _, extracted, _, _, _) = attachment_snapshot(&fx.worker, &id).await.expect("row");
  assert!(extracted
    .as_deref()
    .is_some_and(|text| text.contains("SPIKE_TOKEN_DOCX")));
}

// ---------------------------------------------------------------------------
// Round C: bytes end to end, preview order
// ---------------------------------------------------------------------------

async fn stored_blob(worker: &DbWorker, id: &str) -> Option<Vec<u8>> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      let blob = conn
        .query_row(
          "SELECT data FROM attachments WHERE id = ?",
          rusqlite::params![id],
          |row| row.get::<_, Option<Vec<u8>>>(0),
        )
        .ok()
        .flatten();
      Ok(blob)
    })
    .await
    .expect("blob read")
}

#[tokio::test]
async fn stored_blob_equals_the_uploaded_bytes_exactly() {
  let fx = make_fixture();
  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "tiny.png", "image/png", REAL_PNG)],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
  let id = res.json()["attachment"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let stored = stored_blob(&fx.worker, &id).await.expect("blob");
  // Byte for byte, NUL bytes included: the BLOB round-trips the upload.
  assert_eq!(stored, REAL_PNG);
}
