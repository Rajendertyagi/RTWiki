use super::*;

fn rich_attachment_doc(attachment_id: &str, text: &str) -> String {
  // Bun's `richAttachment` fixture shape verbatim (recovery-fixtures.ts).
  json!([{
    "type": "paragraph",
    "content": [
      {"type": "text", "text": text, "styles": {}},
      {"type": "text", "text": format!("/api/attachments/{attachment_id}"), "styles": {}}
    ]
  }])
  .to_string()
}

async fn trash_attachment(worker: &DbWorker, attachment_id: &str) {
  // Bun's `DELETE /api/attachments/:id` soft-deletes the row.
  exec_sql(
    worker,
    format!(
      "UPDATE attachments SET deleted_at = '2026-01-01T00:00:00.000Z' WHERE id = '{attachment_id}'"
    ),
  )
  .await;
}

async fn search_total(worker: &DbWorker, needle: &str) -> i64 {
  service::list_pages(
    worker,
    &ListPagesOptions {
      search: Some(needle.to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search")
  .total
}

// (23) Audit (a): a trashed attachment's text must not be resurrected by
// restoring a trashed page or by undoing a living page to a revision
// that still references it. Mirrors Bun's
// recovery-page-restore.test.ts "does not resurrect a trashed
// attachment's text ..." cases (both), including the immutable-snapshot
// assertions.
#[tokio::test]
async fn trashed_attachment_text_not_resurrected_on_restore_or_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // --- Restoring a trashed page ---
  let needle = "TRASHED_DOC_RESTORE_5B2A";
  let attachment_id = pid(920);
  seed_attachment(&worker, &attachment_id, needle, "doc.txt").await;
  let page = service::create_page(
    &worker,
    &create_input(
      "With trashed doc",
      PageType::Rich,
      &rich_attachment_doc(&attachment_id, "document follows"),
    ),
  )
  .await
  .expect("create");
  assert_eq!(search_total(&worker, needle).await, 1);

  // Trash the page: its pre-delete revision still holds the attachment text.
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash page");
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let snapshot_search = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == revision_id)
    .and_then(|r| r.search_content)
    .expect("snapshot search content");
  assert!(
    snapshot_search.contains(needle),
    "snapshot holds the text: {snapshot_search}"
  );

  // Trash the attachment: its text stops being findable everywhere.
  trash_attachment(&worker, &attachment_id).await;
  assert_eq!(search_total(&worker, needle).await, 0);

  // Restoring recomputes search text under CURRENT attachment visibility.
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revision_id.clone()),
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.id, page.id);
  let row = search_row(&worker, &page.id)
    .await
    .expect("search row after restore");
  assert!(
    !row.1.contains(needle),
    "restored search must not resurrect trashed text: {}",
    row.1
  );
  assert_eq!(search_total(&worker, needle).await, 0);

  // The immutable snapshot is untouched.
  let after_search = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == revision_id)
    .and_then(|r| r.search_content)
    .expect("snapshot search content after");
  assert_eq!(after_search, snapshot_search);

  // --- Undoing a living page ---
  let needle2 = "LIVING_UNDO_TRASHED_DOC_7E4C";
  let attachment2_id = pid(921);
  seed_attachment(&worker, &attachment2_id, needle2, "doc2.txt").await;
  let with_doc = rich_attachment_doc(&attachment2_id, "document follows");
  let living = service::create_page(&worker, &create_input("Living", PageType::Rich, &with_doc))
    .await
    .expect("create living");
  assert_eq!(search_total(&worker, needle2).await, 1);

  // Move the living page off the attachment; the before-update revision
  // keeps the old content and its extracted text.
  service::update_page(
    &worker,
    &living.id,
    &update_input(&rich_doc("document removed"), living.version),
    None,
  )
  .await
  .expect("move off attachment")
  .expect("updated");
  let before_update = service::list_page_revisions(&worker, &living.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.capture_kind == RevisionCaptureKind::BeforeUpdate)
    .expect("before-update revision");
  assert!(before_update
    .content
    .contains(&format!("/api/attachments/{attachment2_id}")));
  let snapshot2_search = before_update
    .search_content
    .clone()
    .expect("snapshot search");
  assert!(snapshot2_search.contains(needle2));

  // Trash the attachment while the page is living and no longer references it.
  trash_attachment(&worker, &attachment2_id).await;

  // Undo to the revision that still references the now-trashed attachment.
  let undone = service::restore_page(
    &worker,
    &living.id,
    &ServiceRestorePageInput {
      revision_id: Some(before_update.id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("undo")
  .expect("undone");
  assert_eq!(undone.content, with_doc);
  let row = search_row(&worker, &living.id)
    .await
    .expect("search row after undo");
  assert!(
    !row.1.contains(needle2),
    "undo must not resurrect trashed text: {}",
    row.1
  );
  assert_eq!(search_total(&worker, needle2).await, 0);

  // The immutable snapshot is untouched.
  let after2_search = service::list_page_revisions(&worker, &living.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == before_update.id)
    .and_then(|r| r.search_content)
    .expect("snapshot search after undo");
  assert_eq!(after2_search, snapshot2_search);

  shutdown(worker).await;
}

// (24) Audit (b): batch restore of a child whose parent stays trashed
// restores the child to the root, exactly like the single restore
// (Bun pages-batch-restore.test.ts "restores a child whose parent stays
// trashed to the root").
#[tokio::test]
async fn depth65_diagram_read_omits_edit_is_malformed() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  fn nested_diagram(depth: usize, source: &str) -> Value {
    let mut block = json!({"type":"diagram","content":source});
    for _ in 1..depth {
      block = json!({"type":"paragraph","content":[],"children":[block]});
    }
    block
  }

  // Depth 64: read finds it, edit succeeds.
  let at_cap_content = json!([nested_diagram(64, "at-cap source")]).to_string();
  let at_cap = service::create_page(
    &worker,
    &create_input("AtCap", PageType::Rich, &at_cap_content),
  )
  .await
  .expect("create depth-64 page");
  let listed = extract_diagrams(&PageType::Rich, &at_cap.content).expect("extract depth-64");
  assert_eq!(listed.len(), 1);
  assert_eq!(listed[0].source, "at-cap source");
  let edited = service::edit_diagram_source(
    &worker,
    &at_cap.id,
    0,
    "at-cap updated",
    None,
    at_cap.version,
  )
  .await
  .expect("edit depth-64");
  assert_eq!(edited.version, at_cap.version + 1);

  // Depth 65: stored directly (creation validation rejects it, as in Bun).
  let beyond = service::create_page(&worker, &create_input("Beyond", PageType::Rich, "[]"))
    .await
    .expect("create shell page");
  let beyond_content = json!([nested_diagram(65, "beyond-cap source")]).to_string();
  exec_sql(
    &worker,
    format!(
      "UPDATE pages SET content = '{}' WHERE id = '{}'",
      beyond_content.replace('\'', "''"),
      beyond.id
    ),
  )
  .await;
  let stored = service::get_page(&worker, &beyond.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(stored.content, beyond_content);

  // Read omits it.
  let listed = extract_diagrams(&PageType::Rich, &stored.content).expect("extract depth-65");
  assert!(
    listed.is_empty(),
    "depth-65 diagram must be omitted on read"
  );

  // Edit is malformed (422-class), pure and service paths alike, and
  // the stored content/version are unchanged.
  assert!(matches!(
    update_diagram_source(&PageType::Rich, &beyond_content, 0, "edited", None),
    Err(PageError::DiagramMalformed(_))
  ));
  let err = service::edit_diagram_source(&worker, &beyond.id, 0, "edited", None, stored.version)
    .await
    .expect_err("depth-65 edit must be malformed");
  assert!(matches!(err, PageError::DiagramMalformed(_)), "got {err:?}");
  let after = service::get_page(&worker, &beyond.id)
    .await
    .expect("get after")
    .expect("exists");
  assert_eq!(
    after.content, beyond_content,
    "failed edit leaves stored content unchanged"
  );
  assert_eq!(after.version, stored.version);

  shutdown(worker).await;
}

// (27) Audit (e): batch restore of an aged (expired) snapshot does NOT
// answer 410 — `findLatestPreDeleteRevision` excludes expired
// snapshots, so the batch falls back to the legacy restore. Contrast
// the single explicit-revision restore, which 410s (test (9) above).
