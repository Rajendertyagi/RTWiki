use super::*;

// ---------------------------------------------------------------------------
// Markdown conversion refusals
// ---------------------------------------------------------------------------

/// The conversion limit the route enforces on the stored BLOB length.
const MARKDOWN_LIMIT: i64 = rtwiki_lib::core::config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as i64;

/// One stored BLOB just above the limit, written with `zeroblob` so the test
/// process never materialises the payload: the route reads only `length(data)`
/// before refusing, and the fixture inserts rows directly.
async fn seed_oversize_document(worker: &DbWorker, id: &str, blob_len: i64) {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, kind, data, bytes_stored, created_at) \
         VALUES (?1, 'text/markdown', ?2, 'document', zeroblob(?2), 1, '2026-01-01T00:00:00.000Z')",
        rusqlite::params![id, blob_len],
      )?;
      Ok(())
    })
    .await
    .expect("seed oversize document");
}

/// The Markdown route's refusal order, as the handler checks it:
/// 404 (row missing or trashed) → 415 (not a document) → 422 legacy Office →
/// 422 bytes unavailable → 413 too large. Each case asserts the exact status
/// and body so a reordered check cannot pass silently.
///
/// The narrow race (the row disappearing between the metadata read and the
/// bytes read) is not covered: the handler has no injectable seam between
/// `get_download` and `get_bytes`, and racing a real delete against the DB
/// worker is not deterministic. Its outcome is accepted by design: the bytes
/// read sees no row and the handler answers 422 `bytes_unavailable`.
#[tokio::test]
async fn markdown_refusal_order_404_415_422_legacy_422_unavailable_413() {
  let fx = make_fixture();

  // 404: no row at all.
  let res = get(&fx.router, "/api/attachments/missing/markdown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // 415: a living image is not a document, even though it has bytes.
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
  let res = get(&fx.router, "/api/attachments/img1/markdown").await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "Only documents can be converted", "code": "unsupported_media_type"})
  );

  // 422 legacy: refused before the stored bytes are consulted.
  seed_attachment(
    &fx.worker,
    "legacy1",
    "application/msword",
    "document",
    Some(""),
    Some("old.doc"),
    Some(b"legacy-bytes"),
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/legacy1/markdown").await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "Legacy Office files are view-only; save as a modern format to convert them.",
      "code": "legacy_view_only",
      "format": "doc"
    })
  );

  // 404 precedes 422 legacy: a trashed legacy document is simply gone.
  seed_attachment(
    &fx.worker,
    "legacy-gone",
    "application/msword",
    "document",
    None,
    Some("gone.doc"),
    Some(b"legacy-bytes"),
    1,
    Some("2026-02-01T00:00:00.000Z"),
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/legacy-gone/markdown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // 422 bytes_unavailable: a modern document whose data column is NULL.
  seed_attachment(
    &fx.worker,
    "nodata1",
    "text/markdown",
    "document",
    None,
    Some("n.md"),
    None,
    1,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/nodata1/markdown").await;
  assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
  assert_eq!(
    json_body(&res),
    json!({
      "error": "The stored bytes are unavailable.",
      "code": "bytes_unavailable"
    })
  );

  // 415 precedes 422 bytes_unavailable: an image with NULL data is still
  // refused as a non-document first.
  seed_attachment(
    &fx.worker,
    "img-nodata",
    "image/png",
    "image",
    None,
    Some("i.png"),
    None,
    0,
    None,
    "2026-01-01T00:00:00.000Z",
  )
  .await;
  let res = get(&fx.router, "/api/attachments/img-nodata/markdown").await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

  // 413: one byte over the conversion limit, refused from length(data)
  // alone (the BLOB is never read).
  seed_oversize_document(&fx.worker, "huge1", MARKDOWN_LIMIT + 1).await;
  let res = get(&fx.router, "/api/attachments/huge1/markdown").await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
  assert_eq!(
    json_body(&res),
    json!({"error": "This document is too large to convert.", "code": "payload_too_large"})
  );
}
