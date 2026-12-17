use super::*;

#[tokio::test]
async fn hierarchy_move_rules_and_clamping() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P", PageType::Rich, "", "", None, 0).await;
  create(
    &worker,
    &pid(2),
    "A",
    PageType::Rich,
    "",
    "",
    Some(&pid(1)),
    0,
  )
  .await;
  create(
    &worker,
    &pid(3),
    "B",
    PageType::Rich,
    "",
    "",
    Some(&pid(1)),
    1,
  )
  .await;
  create(
    &worker,
    &pid(4),
    "C",
    PageType::Rich,
    "",
    "",
    Some(&pid(1)),
    2,
  )
  .await;

  // Same-parent reorder C to front: contiguous 0..n-1 afterwards.
  let result = repo::move_page(&worker, &pid(4), Some(&pid(1)), 0)
    .await
    .expect("reorder");
  assert_eq!(result.page.position, 0);
  let children = repo::list_child_refs(&worker, Some(&pid(1)))
    .await
    .expect("children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(2).as_str(), pid(3).as_str()]);
  let positions: Vec<i64> = children.iter().map(|c| c.position).collect();
  assert_eq!(positions, [0, 1, 2]);

  // Move into own descendant: 400 with Bun's exact message.
  let err = repo::move_page(&worker, &pid(1), Some(&pid(2)), 0)
    .await
    .expect_err("descendant move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself or its descendants"),
    "got {err:?}"
  );

  // Self-move: 400.
  let err = repo::move_page(&worker, &pid(2), Some(&pid(2)), 0)
    .await
    .expect_err("self move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself"),
    "got {err:?}"
  );

  // Missing page / missing parent: 404.
  let err = repo::move_page(&worker, &pid(999), None, 0)
    .await
    .expect_err("missing page");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Page not found"),
    "got {err:?}"
  );
  let err = repo::move_page(&worker, &pid(2), Some(&pid(999)), 0)
    .await
    .expect_err("missing parent");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"),
    "got {err:?}"
  );

  // Oversized position clamps to the destination end.
  let result = repo::move_page(&worker, &pid(2), None, 999)
    .await
    .expect("clamped move");
  let roots = repo::list_child_refs(&worker, None).await.expect("roots");
  assert_eq!(roots.last().expect("last root").id, pid(2));
  assert_eq!(result.page.parent_id, None);

  shutdown(worker).await;
}

// (12) Soft-delete promotion + revision-backed restore (Path A),
// eligibility after an intervening move, and legacy Path B.
