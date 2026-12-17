use super::*;

// ---------------------------------------------------------------------------
// Import provenance reads (no endpoint in Bun — service reads only)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn provenance_reads_by_id_and_page() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO import_sources (id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type) \
         VALUES ('src1', 'page1', 'att1', 'file', 'notes.txt', 42, 'abc123', 'text/plain')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("seed provenance");

  let by_page = get_import_source_by_page(&fx.worker, "page1")
    .await
    .expect("read by page")
    .expect("row exists");
  assert_eq!(by_page.id, "src1");
  assert_eq!(by_page.attachment_id, "att1");
  assert_eq!(by_page.source_kind, "file");
  assert_eq!(by_page.original_name, "notes.txt");
  assert_eq!(by_page.byte_size, 42);
  assert_eq!(by_page.checksum, "abc123");
  assert_eq!(by_page.mime_type, "text/plain");

  let by_id = get_import_source(&fx.worker, "src1")
    .await
    .expect("read by id")
    .expect("row exists");
  assert_eq!(by_id.page_id, "page1");

  assert!(get_import_source_by_page(&fx.worker, "nope")
    .await
    .expect("read")
    .is_none());
  assert!(get_import_source(&fx.worker, "nope")
    .await
    .expect("read")
    .is_none());
}
