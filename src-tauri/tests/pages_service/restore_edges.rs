use super::*;

#[tokio::test]
async fn batch_restore_child_whose_parent_stays_trashed_restores_to_root() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = service::create_page(
    &worker,
    &create_input("BR Orphan Parent", PageType::Rich, "[]"),
  )
  .await
  .expect("parent");
  let mut child_in = create_input("BR Orphan Child", PageType::Rich, "[]");
  child_in.parent_id = Some(parent.id.clone());
  let child = service::create_page(&worker, &child_in)
    .await
    .expect("child");

  let trashed = service::soft_delete_pages(&worker, &[parent.id.clone(), child.id.clone()], None)
    .await
    .expect("batch trash");
  assert_eq!(trashed.len(), 2);

  // Only the child is requested: its recorded parent is still trashed,
  // so the root fallback applies.
  let restored = service::restore_pages(&worker, std::slice::from_ref(&child.id), None)
    .await
    .expect("batch restore child only");
  assert_eq!(restored, std::slice::from_ref(&child.id));
  let child_after = service::get_page(&worker, &child.id)
    .await
    .expect("get child")
    .expect("child living");
  assert_eq!(child_after.parent_id, None, "child restores to the root");
  assert!(
    service::get_page(&worker, &parent.id)
      .await
      .expect("get parent")
      .is_none(),
    "parent stays trashed"
  );

  shutdown(worker).await;
}

// (25) Audit (c): moving a page to its current position is a valid
// idempotent operation (Bun page-hierarchy.test.ts). Bun asserts the
// destination sibling order; the Rust port additionally asserts the
// version/structure_version are unchanged, which is Bun's behaviour
// (same-parent reindex writes only rows whose position changes, and
// the version bump is parent-change-only).
#[tokio::test]
async fn batch_restore_aged_snapshot_falls_back_to_legacy_not_410() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Aged", PageType::Rich, &rich_doc("aged body")),
  )
  .await
  .expect("create");
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash");
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{revision_id}'"),
  )
  .await;
  // The aged snapshot is no longer eligible as a pre-delete snapshot.
  assert!(
    service::latest_pre_delete_revision_id(&worker, &page.id)
      .await
      .expect("latest after aging")
      .is_none(),
    "aged snapshot must be excluded by the latest-snapshot filter"
  );

  let restored = service::restore_pages(&worker, std::slice::from_ref(&page.id), None)
    .await
    .expect("batch restore of an aged snapshot must not 410");
  assert_eq!(restored, std::slice::from_ref(&page.id));
  let after = service::get_page(&worker, &page.id)
    .await
    .expect("get")
    .expect("restored living");
  assert_eq!(
    after.content,
    rich_doc("aged body"),
    "legacy restore keeps the stored row content"
  );
  assert_eq!(after.deleted_at, None);

  // Legacy fallback logs page.restore, not page.revision.restore.
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert!(
    ops
      .iter()
      .any(|o| o.target_page_id.as_deref() == Some(page.id.as_str())
        && o.operation_kind == OperationKind::PageRestore),
    "legacy batch restore must log page.restore: {ops:?}"
  );
  assert!(
    !ops
      .iter()
      .any(|o| o.target_page_id.as_deref() == Some(page.id.as_str())
        && o.operation_kind == OperationKind::PageRevisionRestore),
    "aged batch restore must not log a revision restore"
  );

  shutdown(worker).await;
}

// (28) Audit (f): backlink counting chunks at 500 bound variables —
// 501 target ids must all be counted, including the one past the
// chunk boundary. Seeded by direct SQL for speed.
