use super::*;

#[tokio::test]
async fn batch_create_order_positions_and_rollback() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = service::create_page(&worker, &create_input("Parent", PageType::Rich, ""))
    .await
    .expect("parent");
  let mut a = create_input("A", PageType::Rich, &rich_doc("a"));
  a.parent_id = Some(parent.id.clone());
  let mut b = create_input("B", PageType::Rich, &rich_doc("b"));
  b.parent_id = Some(parent.id.clone());
  let pages = service::create_pages_batch(&worker, &[a, b])
    .await
    .expect("batch");
  assert_eq!(pages.len(), 2);
  assert_eq!(pages[0].title, "A");
  assert_eq!(pages[0].position, 0);
  assert_eq!(pages[1].title, "B");
  assert_eq!(pages[1].position, 1);

  // A failing item (malformed HTML) rolls the whole batch back.
  let before = count_sql(&worker, "SELECT COUNT(*) FROM pages").await;
  let bad = create_input("Bad", PageType::Html, "<div>not json</div>");
  let good = create_input("Good", PageType::Rich, &rich_doc("good"));
  let err = service::create_pages_batch(&worker, &[good, bad])
    .await
    .expect_err("batch must fail");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM pages").await,
    before
  );
  let list = service::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  assert!(
    !titles(&list.pages).contains(&"Good"),
    "rolled-back page must not exist"
  );

  shutdown(worker).await;
}

// (5) Batch move: ancestor wins, cycle rolls back everything, 404s,
// first-wins dedupe.
#[tokio::test]
async fn batch_move_semantics() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let root = service::create_page(&worker, &create_input("Root", PageType::Rich, ""))
    .await
    .expect("root");
  let dest = service::create_page(&worker, &create_input("Dest", PageType::Rich, ""))
    .await
    .expect("dest");
  let mut p_in = create_input("P", PageType::Rich, "");
  p_in.parent_id = Some(root.id.clone());
  let p = service::create_page(&worker, &p_in).await.expect("P");
  let mut c_in = create_input("C", PageType::Rich, "");
  c_in.parent_id = Some(p.id.clone());
  let c = service::create_page(&worker, &c_in).await.expect("C");

  // Parent + child in one batch: only the ancestor moves; the child
  // rides along inside the subtree (its own move is dropped).
  let moved = service::move_pages(
    &worker,
    &[
      BatchMovePageInput {
        id: c.id.clone(),
        new_parent_id: Some(dest.id.clone()),
        new_position: 0,
      },
      BatchMovePageInput {
        id: p.id.clone(),
        new_parent_id: Some(dest.id.clone()),
        new_position: 0,
      },
    ],
  )
  .await
  .expect("batch move");
  assert_eq!(moved, std::slice::from_ref(&p.id));
  let c_after = service::get_page(&worker, &c.id)
    .await
    .expect("get C")
    .expect("exists");
  assert_eq!(
    c_after.parent_id,
    Some(p.id.clone()),
    "descendant rides along with the ancestor"
  );

  // A cycle combination rolls back even the earlier valid move.
  let x = service::create_page(&worker, &create_input("X", PageType::Rich, ""))
    .await
    .expect("X");
  let y = service::create_page(&worker, &create_input("Y", PageType::Rich, ""))
    .await
    .expect("Y");
  let err = service::move_pages(
    &worker,
    &[
      BatchMovePageInput {
        id: x.id.clone(),
        new_parent_id: Some(y.id.clone()),
        new_position: 0,
      },
      BatchMovePageInput {
        id: y.id.clone(),
        new_parent_id: Some(x.id.clone()),
        new_position: 0,
      },
    ],
  )
  .await
  .expect_err("cycle batch must fail");
  assert!(
    matches!(err, PageError::Hierarchy { status: 400, .. }),
    "got {err:?}"
  );
  let x_after = service::get_page(&worker, &x.id)
    .await
    .expect("get X")
    .expect("exists");
  assert_eq!(
    x_after.parent_id, None,
    "earlier valid move must roll back too"
  );

  // Unknown page: 404, nothing committed.
  let err = service::move_pages(
    &worker,
    &[BatchMovePageInput {
      id: pid(999),
      new_parent_id: None,
      new_position: 0,
    }],
  )
  .await
  .expect_err("unknown page");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Page not found"),
    "got {err:?}"
  );

  // Duplicate ids keep their first move.
  let moved = service::move_pages(
    &worker,
    &[
      BatchMovePageInput {
        id: x.id.clone(),
        new_parent_id: Some(dest.id.clone()),
        new_position: 5,
      },
      BatchMovePageInput {
        id: x.id.clone(),
        new_parent_id: None,
        new_position: 0,
      },
    ],
  )
  .await
  .expect("dedupe move");
  assert_eq!(moved, std::slice::from_ref(&x.id));
  let x_after = service::get_page(&worker, &x.id)
    .await
    .expect("get X")
    .expect("exists");
  assert_eq!(x_after.parent_id, Some(dest.id.clone()), "first move wins");

  shutdown(worker).await;
}

// (6) Batch trash: deepest-first, every requested living page trashed
// (ADR-059), unselected children promoted, unknown/trashed skipped.
#[tokio::test]
async fn batch_trash_deepest_first() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mk = |title: &str, parent: Option<String>| {
    let mut input = create_input(title, PageType::Rich, &rich_doc(title));
    input.parent_id = parent;
    input
  };
  let r = service::create_page(&worker, &mk("R", None))
    .await
    .expect("R");
  let g = service::create_page(&worker, &mk("G", Some(r.id.clone())))
    .await
    .expect("G");
  let p = service::create_page(&worker, &mk("P", Some(g.id.clone())))
    .await
    .expect("P");
  let c = service::create_page(&worker, &mk("C", Some(p.id.clone())))
    .await
    .expect("C");
  let u = service::create_page(&worker, &mk("U", Some(p.id.clone())))
    .await
    .expect("U unselected");

  // Input order is deliberately shallowest-first; the service must
  // trash deepest-first so every named page is trashed.
  let trashed = service::soft_delete_pages(
    &worker,
    &[g.id.clone(), c.id.clone(), p.id.clone(), pid(999)],
    None,
  )
  .await
  .expect("batch trash");
  assert_eq!(trashed, [c.id.clone(), p.id.clone(), g.id.clone()]);
  for page in [&g, &p, &c] {
    assert!(
      service::get_page(&worker, &page.id)
        .await
        .expect("get")
        .is_none(),
      "{} must be trashed",
      page.title
    );
    let revs = service::list_page_revisions(&worker, &page.id, None)
      .await
      .expect("revs");
    assert_eq!(revs.len(), 1);
    assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeSoftDelete);
  }
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(
    ops
      .iter()
      .filter(|o| o.operation_kind == OperationKind::PageTrash)
      .count(),
    3
  );

  // The unselected child was promoted twice (P -> G -> R) and lives under R.
  let u_after = service::get_page(&worker, &u.id)
    .await
    .expect("get U")
    .expect("U lives");
  assert_eq!(u_after.parent_id, Some(r.id.clone()));

  // Already-trashed and unknown ids are skipped; all-unknown is empty.
  let again = service::soft_delete_pages(&worker, &[g.id.clone(), pid(998)], None)
    .await
    .expect("re-trash");
  assert!(again.is_empty());

  shutdown(worker).await;
}

// (7) Batch restore: shallowest-first back under each other; skips.
#[tokio::test]
async fn batch_restore_shallowest_first_and_skips() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mk = |title: &str, parent: Option<String>| {
    let mut input = create_input(title, PageType::Rich, &rich_doc(title));
    input.parent_id = parent;
    input
  };
  let g = service::create_page(&worker, &mk("G", None))
    .await
    .expect("G");
  let p = service::create_page(&worker, &mk("P", Some(g.id.clone())))
    .await
    .expect("P");
  let c = service::create_page(&worker, &mk("C", Some(p.id.clone())))
    .await
    .expect("C");
  let living = service::create_page(&worker, &mk("Living", None))
    .await
    .expect("Living");

  service::soft_delete_pages(&worker, &[g.id.clone(), p.id.clone(), c.id.clone()], None)
    .await
    .expect("trash all");

  // Shuffled input + an unknown id + a living id: restored
  // shallowest-first, skips dropped.
  let restored = service::restore_pages(
    &worker,
    &[
      c.id.clone(),
      pid(999),
      living.id.clone(),
      g.id.clone(),
      p.id.clone(),
    ],
    None,
  )
  .await
  .expect("batch restore");
  assert_eq!(restored, [g.id.clone(), p.id.clone(), c.id.clone()]);
  let c_after = service::get_page(&worker, &c.id)
    .await
    .expect("get C")
    .expect("C restored");
  assert_eq!(c_after.parent_id, Some(p.id.clone()));
  let p_after = service::get_page(&worker, &p.id)
    .await
    .expect("get P")
    .expect("P restored");
  assert_eq!(p_after.parent_id, Some(g.id.clone()));

  // All-unknown batch: empty list, not an error.
  let none = service::restore_pages(&worker, &[pid(997), pid(996)], None)
    .await
    .expect("restore none");
  assert!(none.is_empty());

  shutdown(worker).await;
}

// (8) Batch restore 410: a corrupt (non-NULL) pre-delete snapshot
// throws RecoveryDataExpired and rolls the whole batch back. Mirrors
// Bun's exact condition (pages-batch-restore.test.ts:272): aging or
// NULLing would NOT 410 here because findLatestPreDeleteRevision
// excludes those and falls back to legacy.
#[tokio::test]
async fn batch_restore_410_rolls_back() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let valid = service::create_page(
    &worker,
    &create_input("Valid", PageType::Rich, &rich_doc("v")),
  )
  .await
  .expect("valid");
  let invalid = service::create_page(
    &worker,
    &create_input("Invalid", PageType::Rich, &rich_doc("i")),
  )
  .await
  .expect("invalid");
  for page in [&valid, &invalid] {
    service::soft_delete_page(&worker, &page.id, None)
      .await
      .expect("trash");
  }
  // Corrupt ONE pre-delete snapshot's children JSON (non-NULL, so it
  // passes the latest-snapshot filter and reaches strict validation).
  let rev_id = service::latest_pre_delete_revision_id(&worker, &invalid.id)
    .await
    .expect("latest")
    .expect("snapshot exists");
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET children_snapshot = 'not-valid-json' WHERE id = '{rev_id}'"),
  )
  .await;

  let err = service::restore_pages(&worker, &[valid.id.clone(), invalid.id.clone()], None)
    .await
    .expect_err("batch restore must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");
  assert_eq!(format!("{err}"), "This change is too old to undo.");

  // Whole transaction rolled back: both still trashed, no restore ops.
  for page in [&valid, &invalid] {
    assert!(service::get_page(&worker, &page.id)
      .await
      .expect("get")
      .is_none());
  }
  assert_eq!(
    count_sql(
      &worker,
      &format!(
        "SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}' AND operation_kind IN ('page.restore', 'page.revision.restore')",
        valid.id
      ),
    )
    .await,
    0
  );

  shutdown(worker).await;
}

#[tokio::test]
async fn batch_move_explicit_order_parent_child_outdent_and_rollback() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let root = service::create_page(&worker, &create_input("Root", PageType::Rich, ""))
    .await
    .expect("root");
  let mut p_in = create_input("Parent", PageType::Rich, "");
  p_in.parent_id = Some(root.id.clone());
  let parent = service::create_page(&worker, &p_in).await.expect("parent");
  let mut c_in = create_input("Child", PageType::Rich, "");
  c_in.parent_id = Some(parent.id.clone());
  let child = service::create_page(&worker, &c_in).await.expect("child");

  // Explicit-order mode (preserve_subtrees = false): parent+child outdent both become root siblings.
  let moved = service::move_pages_with_options(
    &worker,
    &[
      BatchMovePageInput { id: parent.id.clone(), new_parent_id: None, new_position: 1 },
      BatchMovePageInput { id: child.id.clone(), new_parent_id: None, new_position: 2 },
    ],
    false,
  )
  .await
  .expect("explicit batch outdent");
  assert_eq!(moved, vec![parent.id.clone(), child.id.clone()]);
  let p_after = service::get_page(&worker, &parent.id).await.unwrap().unwrap();
  let c_after = service::get_page(&worker, &child.id).await.unwrap().unwrap();
  assert_eq!(p_after.parent_id, None);
  assert_eq!(c_after.parent_id, None);
  assert_eq!(p_after.position, 1);
  assert_eq!(c_after.position, 2);

  // Explicit-order rollback: a later invalid move rolls back the earlier valid move completely.
  let err = service::move_pages_with_options(
    &worker,
    &[
      BatchMovePageInput { id: parent.id.clone(), new_parent_id: Some(root.id.clone()), new_position: 0 },
      BatchMovePageInput { id: root.id.clone(), new_parent_id: Some(parent.id.clone()), new_position: 0 },
    ],
    false,
  )
  .await
  .expect_err("cycle in explicit batch must roll back");
  assert!(matches!(err, PageError::Hierarchy { status: 400, .. }), "got {err:?}");
  let p_rolled = service::get_page(&worker, &parent.id).await.unwrap().unwrap();
  assert_eq!(p_rolled.parent_id, None, "earlier move must roll back");

  shutdown(worker).await;
}

// (9) Single restore: expired revision 410 (no mutation), wrong-page
// revision 410, require_trashed refuses a living page, living undo.
