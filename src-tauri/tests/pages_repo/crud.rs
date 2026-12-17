use super::*;

#[tokio::test]
async fn create_get_list_round_trip_exact_fields() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = create(&worker, &pid(1), "Parent", PageType::Rich, "", "", None, 0).await;
  let content = serde_json::json!({"version":1,"markdown":"# Hello"}).to_string();
  let page = repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(2),
      title: "Child Page".to_string(),
      page_type: PageType::Markdown,
      content: content.clone(),
      search_content: "hello search".to_string(),
      parent_id: Some(parent.id.clone()),
      position: 3,
      icon: Some(NoteIcon::Star),
      color: Some(NoteColor::Teal),
      is_template: true,
      is_snippet: true,
    },
  )
  .await
  .expect("create child");

  assert_eq!(page.id, pid(2));
  assert_eq!(page.title, "Child Page");
  assert_eq!(page.content, content);
  assert_eq!(page.page_type, PageType::Markdown);
  assert_eq!(page.parent_id, Some(parent.id.clone()));
  assert_eq!(page.position, 3);
  assert_eq!(page.version, 1);
  assert_eq!(page.structure_version, 0);
  assert_eq!(page.icon, Some(NoteIcon::Star));
  assert_eq!(page.color, Some(NoteColor::Teal));
  assert!(page.is_template && page.is_snippet);
  assert_eq!(page.deleted_at, None);
  assert_eq!(
    page.created_at.len(),
    24,
    "ISO millis Z: {}",
    page.created_at
  );
  assert!(page.created_at.ends_with('Z'));
  assert_eq!(page.created_at, page.updated_at);

  let fetched = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(fetched, page);
  assert!(repo::get_page(&worker, &pid(999))
    .await
    .expect("get missing")
    .is_none());
  let err = repo::get_page_or_throw(&worker, &pid(999))
    .await
    .expect_err("must throw");
  assert_eq!(format!("{err}"), format!("Page not found: {}", pid(999)));

  let list = repo::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  assert_eq!(list.total, 2);
  assert!(list.pages.iter().any(|p| p.id == pid(2)));

  shutdown(worker).await;
}

// (2) Living-only filtering after soft delete.
#[tokio::test]
async fn living_only_filtering_after_soft_delete() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(
    &worker,
    &pid(1),
    "Alpha",
    PageType::Rich,
    &rich_doc("a"),
    "alphaunique",
    None,
    0,
  )
  .await;
  create(
    &worker,
    &pid(2),
    "Beta",
    PageType::Rich,
    &rich_doc("b"),
    "betaunique",
    None,
    1,
  )
  .await;

  let trashed = repo::soft_delete_page(&worker, &pid(1), "alphaunique", RecoveryActor::LocalClient)
    .await
    .expect("soft delete");
  assert!(trashed);
  // Second delete of an already-trashed page is a no-op false.
  let again = repo::soft_delete_page(&worker, &pid(1), "alphaunique", RecoveryActor::LocalClient)
    .await
    .expect("soft delete again");
  assert!(!again);

  assert!(repo::get_page(&worker, &pid(1))
    .await
    .expect("get")
    .is_none());
  let list = repo::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  assert_eq!(titles(&list.pages), ["Beta"]);
  let found = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("alphaunique".to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search");
  assert_eq!(found.total, 0, "trashed page must not be searchable");
  let trash = repo::list_trashed_pages(&worker)
    .await
    .expect("trashed list");
  assert_eq!(trash.total, 1);
  assert_eq!(trash.pages[0].id, pid(1));
  assert!(trash.pages[0].deleted_at.is_some());

  shutdown(worker).await;
}

// (3) Ordering: updated_at DESC (+rowid tie-break), child position/rowid.
#[tokio::test]
async fn ordering_updated_at_and_child_position() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P1", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "P2", PageType::Rich, "", "", None, 1).await;
  create(&worker, &pid(3), "P3", PageType::Rich, "", "", None, 2).await;
  exec_sql(
    &worker,
    &format!(
      "UPDATE pages SET updated_at = '2026-01-01T00:00:00.000Z' WHERE id = '{}'",
      pid(1)
    ),
  )
  .await;
  exec_sql(
    &worker,
    &format!(
      "UPDATE pages SET updated_at = '2026-01-03T00:00:00.000Z' WHERE id = '{}'",
      pid(2)
    ),
  )
  .await;
  exec_sql(
    &worker,
    &format!(
      "UPDATE pages SET updated_at = '2026-01-02T00:00:00.000Z' WHERE id = '{}'",
      pid(3)
    ),
  )
  .await;

  let list = repo::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  assert_eq!(titles(&list.pages), ["P2", "P3", "P1"]);

  // Tie on updated_at: rowid DESC (later-inserted first), as in Bun.
  exec_sql(
    &worker,
    &format!(
      "UPDATE pages SET updated_at = '2026-01-02T00:00:00.000Z' WHERE id = '{}'",
      pid(1)
    ),
  )
  .await;
  let list = repo::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  let ids: Vec<&str> = list.pages.iter().map(|p| p.id.as_str()).collect();
  let p3_at = ids.iter().position(|i| *i == pid(3)).expect("p3");
  let p1_at = ids.iter().position(|i| *i == pid(1)).expect("p1");
  assert!(
    p3_at < p1_at,
    "rowid tie-break: P3 (later rowid) before P1: {ids:?}"
  );

  // Children ordered by position, ties by rowid (insertion order).
  create(&worker, &pid(10), "Parent", PageType::Rich, "", "", None, 9).await;
  create(
    &worker,
    &pid(11),
    "C-pos2",
    PageType::Rich,
    "",
    "",
    Some(&pid(10)),
    2,
  )
  .await;
  create(
    &worker,
    &pid(12),
    "C-pos0",
    PageType::Rich,
    "",
    "",
    Some(&pid(10)),
    0,
  )
  .await;
  create(
    &worker,
    &pid(13),
    "C-pos1",
    PageType::Rich,
    "",
    "",
    Some(&pid(10)),
    1,
  )
  .await;
  create(
    &worker,
    &pid(14),
    "C-tie-a",
    PageType::Rich,
    "",
    "",
    Some(&pid(10)),
    5,
  )
  .await;
  create(
    &worker,
    &pid(15),
    "C-tie-b",
    PageType::Rich,
    "",
    "",
    Some(&pid(10)),
    5,
  )
  .await;
  let children = repo::list_child_refs(&worker, Some(&pid(10)))
    .await
    .expect("children");
  let child_ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(
    child_ids,
    [
      pid(12).as_str(),
      pid(13).as_str(),
      pid(11).as_str(),
      pid(14).as_str(),
      pid(15).as_str()
    ]
  );

  shutdown(worker).await;
}

// (4) Version CAS at repo level: success, conflict without partial
// write, no-op update, missing page.
#[tokio::test]
async fn next_child_position_living_only() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  assert_eq!(
    repo::next_child_position(&worker, None)
      .await
      .expect("next"),
    0
  );
  create(&worker, &pid(1), "R1", PageType::Rich, "", "", None, 0).await;
  assert_eq!(
    repo::next_child_position(&worker, None)
      .await
      .expect("next"),
    1
  );
  create(&worker, &pid(2), "R2", PageType::Rich, "", "", None, 1).await;
  assert_eq!(
    repo::next_child_position(&worker, None)
      .await
      .expect("next"),
    2
  );

  // Trashing the last root compacts siblings; next reuses the freed tail.
  repo::soft_delete_page(&worker, &pid(2), "", RecoveryActor::LocalClient)
    .await
    .expect("trash R2");
  assert_eq!(
    repo::next_child_position(&worker, None)
      .await
      .expect("next"),
    1
  );

  // Child level is independent.
  assert_eq!(
    repo::next_child_position(&worker, Some(&pid(1)))
      .await
      .expect("next child"),
    0
  );
  create(
    &worker,
    &pid(3),
    "Kid",
    PageType::Rich,
    "",
    "",
    Some(&pid(1)),
    0,
  )
  .await;
  assert_eq!(
    repo::next_child_position(&worker, Some(&pid(1)))
      .await
      .expect("next child"),
    1
  );

  shutdown(worker).await;
}

// (16) restoreLivingPageCore: living-page undo from a revision.
#[tokio::test]
async fn prepared_statement_cache_keeps_reads_correct_under_churn() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(
    &worker,
    &pid(1),
    "One",
    PageType::Rich,
    &rich_doc("one"),
    "one",
    None,
    0,
  )
  .await;
  create(
    &worker,
    &pid(2),
    "Two",
    PageType::Rich,
    &rich_doc("two"),
    "two",
    None,
    1,
  )
  .await;

  for _ in 0..20 {
    assert!(repo::get_page(&worker, &pid(1))
      .await
      .expect("get")
      .is_some());
    let listed = repo::list_pages(&worker, &ListPagesOptions::default())
      .await
      .expect("list");
    assert_eq!(listed.pages.len(), 2);
    assert!(repo::list_backlinks(&worker, &pid(1))
      .await
      .expect("backlinks")
      .is_empty());
  }
  let page = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("page");
  assert_eq!(page.title, "Two");

  shutdown(worker).await;
}
