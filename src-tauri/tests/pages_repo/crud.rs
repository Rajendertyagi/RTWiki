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

// (16) Prepared-statement cache: hot fixed SQL stays cached while the
// dynamic update/backlink shapes churn it; every read must stay correct.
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

  // Dynamic UPDATE: every field combination (2^7 shapes plus the no-op)
  // prepares a distinct SQL string, so the cache is churned hard. Each
  // write bumps the version, which the next CAS needs.
  let mut version = 1;
  for combo in 0..128u32 {
    let fields = UpdatePageCoreFields {
      title: (combo & 1 != 0).then(|| format!("Two {combo}")),
      content: (combo & 2 != 0).then(|| rich_doc("two")),
      page_type: (combo & 4 != 0).then_some(PageType::Rich),
      icon: (combo & 8 != 0).then_some(Some(NoteIcon::Star)),
      color: (combo & 16 != 0).then_some(Some(NoteColor::Teal)),
      is_template: (combo & 32 != 0).then_some(true),
      is_snippet: (combo & 64 != 0).then_some(true),
      search_content: None,
      version,
    };
    let updated = repo::update_page(&worker, &pid(2), fields)
      .await
      .expect("update")
      .expect("page exists");
    version = updated.version;
  }
  // Normalize page 2 so the list expectations below are exact: it ends
  // as a template snippet with the original title and search text.
  let updated = repo::update_page(
    &worker,
    &pid(2),
    UpdatePageCoreFields {
      title: Some("Two".to_string()),
      content: Some(rich_doc("two")),
      page_type: None,
      icon: Some(None),
      color: Some(None),
      is_template: Some(true),
      is_snippet: Some(true),
      search_content: Some("two".to_string()),
      version,
    },
  )
  .await
  .expect("normalize")
  .expect("page exists");
  assert_eq!(updated.version, version + 1);

  // Hot fixed LIST statements: the plain and the search branch, each
  // with all four flag-suffix variants (and the whitespace term that
  // falls back to the plain branch), repeated so each cached variant is
  // reused instead of re-prepared.
  let expected_total = |term: Option<&str>, template: bool, snippet: bool| -> i64 {
    let matched: &[u32] = match term {
      Some("one") => &[1],
      Some("two") => &[2],
      _ => &[1, 2],
    };
    matched
      .iter()
      .filter(|n| {
        let (is_template, is_snippet) = (**n == 2, **n == 2);
        (!template || is_template) && (!snippet || is_snippet)
      })
      .count() as i64
  };
  for _ in 0..10 {
    for (template, snippet) in [(false, false), (true, false), (false, true), (true, true)] {
      for term in [None, Some("one"), Some("two"), Some("   ")] {
        let listed = repo::list_pages(
          &worker,
          &ListPagesOptions {
            search: term.map(str::to_string),
            template,
            snippet,
            ..Default::default()
          },
        )
        .await
        .expect("list");
        assert_eq!(
          listed.total,
          expected_total(term, template, snippet),
          "term={term:?} template={template} snippet={snippet}"
        );
        assert_eq!(listed.pages.len() as i64, listed.total);
      }
    }
  }

  // Dynamic backlink-count SQL: many distinct placeholder counts,
  // including several 500-id chunks in one call. The real link must keep
  // counting 1 whatever the chunk shape.
  {
    let source = pid(1);
    submit_page(&worker, move |conn| {
      repo::replace_outgoing_links_core(conn, &source, &[pid(2)])
    })
    .await
    .expect("replace links");
  }
  for _ in 0..10 {
    assert!(repo::get_page(&worker, &pid(1))
      .await
      .expect("get")
      .is_some());
    assert!(repo::list_backlinks(&worker, &pid(1))
      .await
      .expect("backlinks")
      .is_empty());
    assert_eq!(
      repo::list_backlinks(&worker, &pid(2))
        .await
        .expect("backlinks")
        .len(),
      1
    );
  }
  for total in [1usize, 2, 3, 17, 64, 65, 127, 255, 500, 501, 999, 1000] {
    let ids: Vec<String> = (0..total)
      .map(|n| {
        if n == 0 {
          pid(2)
        } else {
          pid(1_000 + n as u32)
        }
      })
      .collect();
    let counts = repo::count_backlinks_by_target(&worker, &ids)
      .await
      .expect("counts");
    assert_eq!(counts.get(&pid(2)), Some(&1), "ids={total}");
    assert_eq!(
      counts.len(),
      1,
      "ids={total}: only the linked target counts"
    );
  }

  let page = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("page");
  assert_eq!(page.title, "Two");

  shutdown(worker).await;
}
