use super::*;

#[tokio::test]
async fn hierarchy_rejections() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Create under a missing parent: 404 HierarchyError, no page written.
  let mut orphan = create_input("Orphan", PageType::Rich, "");
  orphan.parent_id = Some(pid(999));
  let err = service::create_page(&worker, &orphan)
    .await
    .expect_err("missing parent");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"),
    "got {err:?}"
  );
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, 0);

  let parent = service::create_page(&worker, &create_input("P", PageType::Rich, ""))
    .await
    .expect("parent");
  let mut child_input = create_input("C", PageType::Rich, "");
  child_input.parent_id = Some(parent.id.clone());
  let child = service::create_page(&worker, &child_input)
    .await
    .expect("child");
  let mut grandchild_input = create_input("G", PageType::Rich, "");
  grandchild_input.parent_id = Some(child.id.clone());
  let grandchild = service::create_page(&worker, &grandchild_input)
    .await
    .expect("grandchild");

  // Move under own descendant: 400.
  let err = service::move_page(&worker, &parent.id, Some(&grandchild.id), 0)
    .await
    .expect_err("descendant move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself or its descendants"),
    "got {err:?}"
  );
  // Self-move: 400 with the shorter message.
  let err = service::move_page(&worker, &child.id, Some(&child.id), 0)
    .await
    .expect_err("self move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself"),
    "got {err:?}"
  );
  // Missing page / missing parent: 404.
  let err = service::move_page(&worker, &pid(999), None, 0)
    .await
    .expect_err("missing page");
  assert!(
    matches!(&err, PageError::Hierarchy { status: 404, .. }),
    "got {err:?}"
  );
  let err = service::move_page(&worker, &child.id, Some(&pid(999)), 0)
    .await
    .expect_err("missing parent");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"),
    "got {err:?}"
  );

  // Create under a trashed parent: the parent is not living, so 404.
  service::soft_delete_page(&worker, &parent.id, None)
    .await
    .expect("trash parent");
  let mut under_trashed = create_input("UnderTrashed", PageType::Rich, "");
  under_trashed.parent_id = Some(parent.id.clone());
  let err = service::create_page(&worker, &under_trashed)
    .await
    .expect_err("trashed parent");
  assert!(
    matches!(&err, PageError::Hierarchy { status: 404, .. }),
    "got {err:?}"
  );

  shutdown(worker).await;
}

// (4) Batch create: order/positions preserved; one bad item rolls back all.
