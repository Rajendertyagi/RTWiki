use super::*;

#[tokio::test]
async fn search_index_sync_upsert_delete_reindex() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let _page = create(
    &worker,
    &pid(1),
    "Indexed",
    PageType::Rich,
    &rich_doc("body"),
    "alpha",
    None,
    0,
  )
  .await;
  assert_eq!(
    search_row(&worker, &pid(1)).await,
    Some(("Indexed".to_string(), "alpha".to_string()))
  );

  // Title-only update without search_content: preserves valid extracted
  // search_index.content instead of overwriting it with raw stored JSON.
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      title: Some("Retitled".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("title update");
  let row = search_row(&worker, &pid(1)).await.expect("row");
  assert_eq!(row.0, "Retitled");
  assert_eq!(
    row.1, "alpha",
    "title-only repo update preserves extracted search_index.content"
  );

  // Metadata-only update without search_content also preserves extracted
  // search_index.content without rewriting the search row.
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      is_snippet: Some(true),
      version: 2,
      ..Default::default()
    },
  )
  .await
  .expect("metadata update");
  let row = search_row(&worker, &pid(1)).await.expect("row");
  assert_eq!(row.0, "Retitled");
  assert_eq!(
    row.1, "alpha",
    "metadata-only repo update preserves extracted search_index.content"
  );

  // A search-only update changes no page field, so the core returns the
  // stored page without writing and the search row is NOT upserted.
  let noop = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      search_content: Some("beta".to_string()),
      version: 3,
      ..Default::default()
    },
  )
  .await
  .expect("search-only update")
  .expect("returns page");
  assert_eq!(noop.version, 3);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "alpha");
  // Explicit search_content upserts alongside a real field change.
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      title: Some("Retitled Again".to_string()),
      search_content: Some("beta".to_string()),
      version: 3,
      ..Default::default()
    },
  )
  .await
  .expect("search update");
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "beta");

  // Reindex recreates a missing row from the page title, version untouched.
  exec_sql(
    &worker,
    &format!("DELETE FROM search_index WHERE page_id = '{}'", pid(1)),
  )
  .await;
  assert!(search_row(&worker, &pid(1)).await.is_none());
  let before = repo::get_page(&worker, &pid(1))
    .await
    .expect("get")
    .expect("exists");
  repo::reindex_page_search(&worker, &pid(1), "gamma")
    .await
    .expect("reindex");
  assert_eq!(
    search_row(&worker, &pid(1)).await,
    Some(("Retitled Again".to_string(), "gamma".to_string()))
  );
  let after = repo::get_page(&worker, &pid(1))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(
    after.version, before.version,
    "reindex must not bump version"
  );

  // Soft delete removes the row; reindexing a trashed page creates none.
  repo::soft_delete_page(&worker, &pid(1), "gamma", RecoveryActor::LocalClient)
    .await
    .expect("trash");
  assert!(search_row(&worker, &pid(1)).await.is_none());
  repo::reindex_page_search(&worker, &pid(1), "delta")
    .await
    .expect("reindex trashed");
  assert!(search_row(&worker, &pid(1)).await.is_none());

  // Legacy restore (no revision) recreates the row from stored content.
  let restored = repo::restore_page(
    &worker,
    &pid(1),
    RestorePageCoreOptions {
      revision: None,
      children: None,
      links: None,
      search_content: None,
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(
    search_row(&worker, &pid(1)).await.expect("row").1,
    restored.content
  );

  shutdown(worker).await;
}

// (7) LIKE search: title+content, literal %/_/\, ASCII case, limits,
// flag composition. Mirrors Bun pages.test.ts wildcard cases.
#[tokio::test]
async fn like_search_literals_case_limits_and_flags() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(
    &worker,
    &pid(1),
    "100% done",
    PageType::Rich,
    &rich_doc("percent"),
    "percent",
    None,
    0,
  )
  .await;
  create(
    &worker,
    &pid(2),
    "100X done",
    PageType::Rich,
    &rich_doc("other"),
    "other",
    None,
    1,
  )
  .await;
  create(
    &worker,
    &pid(3),
    "a_b",
    PageType::Rich,
    &rich_doc("under"),
    "under",
    None,
    2,
  )
  .await;
  create(
    &worker,
    &pid(4),
    "axb",
    PageType::Rich,
    &rich_doc("other2"),
    "other2",
    None,
    3,
  )
  .await;
  create(
    &worker,
    &pid(5),
    "Quantum Physics Notes",
    PageType::Rich,
    &rich_doc("quarks"),
    "quarks",
    None,
    4,
  )
  .await;
  create(
    &worker,
    &pid(6),
    "Back\\Slash",
    PageType::Rich,
    &rich_doc("bs"),
    "bs",
    None,
    5,
  )
  .await;

  let search = |term: &str| ListPagesOptions {
    search: Some(term.to_string()),
    ..Default::default()
  };

  let r = repo::list_pages(&worker, &search("100%"))
    .await
    .expect("search");
  assert_eq!(titles(&r.pages), ["100% done"], "% must match literally");
  let r = repo::list_pages(&worker, &search("a_b"))
    .await
    .expect("search");
  assert_eq!(titles(&r.pages), ["a_b"], "_ must match literally");
  let r = repo::list_pages(&worker, &search("Back\\Slash"))
    .await
    .expect("search");
  assert_eq!(
    titles(&r.pages),
    ["Back\\Slash"],
    "backslash must match literally"
  );
  // SQLite LIKE is ASCII case-insensitive (Bun relies on the same default).
  let r = repo::list_pages(&worker, &search("physics"))
    .await
    .expect("search");
  assert_eq!(titles(&r.pages), ["Quantum Physics Notes"]);
  // Content-only term finds the page.
  let r = repo::list_pages(&worker, &search("quarks"))
    .await
    .expect("search");
  assert_eq!(titles(&r.pages), ["Quantum Physics Notes"]);

  // Limit/offset with exact total.
  for n in 0..5u32 {
    create(
      &worker,
      &pid(20 + n),
      &format!("Common {n}"),
      PageType::Rich,
      "",
      "commonword",
      None,
      10 + n as i64,
    )
    .await;
  }
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("commonword".to_string()),
      limit: 2,
      offset: 0,
      ..Default::default()
    },
  )
  .await
  .expect("search page 1");
  assert_eq!(r.pages.len(), 2);
  assert_eq!(r.total, 5);
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("commonword".to_string()),
      limit: 2,
      offset: 4,
      ..Default::default()
    },
  )
  .await
  .expect("search page 3");
  assert_eq!(r.pages.len(), 1);
  assert_eq!(r.total, 5);

  // Whitespace-only search takes the plain branch (all living pages).
  let r = repo::list_pages(&worker, &search("   "))
    .await
    .expect("blank search");
  assert_eq!(r.total, 11);

  // Flag filters compose with search.
  repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(30),
      title: "Flagged".to_string(),
      page_type: PageType::Rich,
      content: String::new(),
      search_content: "flagword".to_string(),
      parent_id: None,
      position: 99,
      icon: None,
      color: None,
      is_template: true,
      is_snippet: false,
    },
  )
  .await
  .expect("flagged");
  create(
    &worker,
    &pid(31),
    "Plain",
    PageType::Rich,
    "",
    "flagword",
    None,
    100,
  )
  .await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("flagword".to_string()),
      template: true,
      ..Default::default()
    },
  )
  .await
  .expect("flag search");
  assert_eq!(titles(&r.pages), ["Flagged"]);

  shutdown(worker).await;
}

// (7b) End-to-end: extraction feeds the index the LIKE query scans.
#[tokio::test]
async fn search_extraction_end_to_end() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Nested list text is findable; diagram source is not.
  let rich = serde_json::json!([{
    "type":"bulletListItem","props":{},
    "content":[{"type":"text","text":"outer"}],
    "children":[{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"nestedneedle"}],"children":[]}]
  }])
  .to_string();
  let search = extract_searchable_content(&PageType::Rich, &rich);
  create(
    &worker,
    &pid(1),
    "Nested",
    PageType::Rich,
    &rich,
    &search,
    None,
    0,
  )
  .await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("nestedneedle".to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search");
  assert_eq!(titles(&r.pages), ["Nested"]);

  let diagram_search =
    extract_searchable_content(&PageType::Diagram, r#"{"source":"graph TD needle"}"#);
  assert_eq!(diagram_search, "");
  create(
    &worker,
    &pid(2),
    "DiagramPage",
    PageType::Diagram,
    r#"{"source":"graph TD needle"}"#,
    &diagram_search,
    None,
    1,
  )
  .await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("needle".to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search");
  assert_eq!(
    titles(&r.pages),
    ["Nested"],
    "diagram source must not be indexed"
  );

  shutdown(worker).await;
}

// (8) Links/backlinks/counts, broken links, duplicate copy rules.
