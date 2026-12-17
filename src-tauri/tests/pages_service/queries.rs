use super::*;

#[tokio::test]
async fn title_only_update_reuses_the_search_extraction() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = rich_doc("alpha beta");
  let page = service::create_page(&worker, &create_input("Old", PageType::Rich, &content))
    .await
    .expect("create");
  let search_before = search_row(&worker, &page.id).await.expect("search row");

  let updated = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("New".to_string()),
      content: None,
      version: 1,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("update")
  .expect("updated");
  assert_eq!(updated.title, "New");
  assert_eq!(updated.content, content, "content untouched");
  let search_after = search_row(&worker, &page.id).await.expect("search row");
  assert_eq!(search_after.0, "New");
  assert_eq!(search_after.1, search_before.1, "search text unchanged");

  let expected =
    rtwiki_lib::features::pages::search::extract_searchable_content(&PageType::Rich, &content);
  let revs = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeUpdate);
  assert_eq!(revs[0].search_content.as_deref(), Some(expected.as_str()));

  shutdown(worker).await;
}

// (10) Template-based create copies type/content/icon/colour verbatim;
// the template wins over client fields; unavailable templates refuse.
#[tokio::test]
async fn list_backlink_counts_and_snippets() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let b = service::create_page(&worker, &create_input("B", PageType::Rich, &rich_doc("b")))
    .await
    .expect("B");
  let a = service::create_page(
    &worker,
    &create_input(
      "A",
      PageType::Rich,
      &rich_link_doc(&b.id, "Before ", "the link"),
    ),
  )
  .await
  .expect("A");
  let c = service::create_page(
    &worker,
    &create_input("C", PageType::Rich, &rich_link_doc(&b.id, "See ", "B page")),
  )
  .await
  .expect("C");
  // B links back to A.
  service::update_page(
    &worker,
    &b.id,
    &update_input(&rich_link_doc(&a.id, "Back to ", "A"), 1),
    None,
  )
  .await
  .expect("update B")
  .expect("updated");

  let list = service::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list");
  let count_of = |id: &str| {
    list
      .pages
      .iter()
      .find(|p| p.id == id)
      .and_then(|p| p.backlink_count)
      .expect("count merged")
  };
  assert_eq!(count_of(&b.id), 2, "A and C link to B");
  assert_eq!(count_of(&a.id), 1, "B links to A");
  assert_eq!(count_of(&c.id), 0);

  // Single-page reads do not carry the merged count (Bun parity).
  let single = service::get_page(&worker, &b.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(single.backlink_count, None);

  let backlinks = service::list_backlinks(&worker, &b.id)
    .await
    .expect("backlinks");
  assert_eq!(backlinks.len(), 2);
  let a_entry = backlinks
    .iter()
    .find(|e: &&BacklinkEntry| e.id == a.id)
    .expect("A entry");
  assert_eq!(a_entry.title, "A");
  assert_eq!(a_entry.snippet.as_deref(), Some("Before  the link"));

  let outgoing = service::list_outgoing_links(&worker, &a.id)
    .await
    .expect("outgoing");
  assert_eq!(outgoing.len(), 1);
  assert_eq!(outgoing[0].id, b.id);
  assert_eq!(outgoing[0].snippet, None);

  shutdown(worker).await;
}

// (13) Search composition incl. attachment text; reindex on removal.
#[tokio::test]
async fn search_composition_with_attachment_text() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let attachment_id = pid(910);
  seed_attachment(&worker, &attachment_id, "zebra attachment words", "doc.pdf").await;
  let content = json!([
    {"type":"paragraph","content":[{"type":"text","text":"plain prose"}]},
    {"type":"image","props":{"url":format!("/api/attachments/{attachment_id}")},"children":[]}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("WithDoc", PageType::Rich, &content))
    .await
    .expect("create");
  let row = search_row(&worker, &page.id).await.expect("row");
  assert_eq!(row.1, "plain prose\n\nzebra attachment words");

  // The attachment's words find the page through the LIKE index.
  let found = service::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("zebra".to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search");
  assert_eq!(titles(&found.pages), ["WithDoc"]);

  // Deleting the attachment row + reindex removes its words.
  exec_sql(
    &worker,
    format!("DELETE FROM attachments WHERE id = '{attachment_id}'"),
  )
  .await;
  let reindexed = service::reindex_pages_referencing_attachment(&worker, &attachment_id)
    .await
    .expect("reindex");
  assert_eq!(reindexed, 1);
  let row = search_row(&worker, &page.id).await.expect("row");
  assert_eq!(row.1, "plain prose");

  shutdown(worker).await;
}

// (14) Prune retention through the service: expired ops deleted,
// newest revision kept, shared revision survives.
#[tokio::test]
async fn prune_retention_service_pass() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Pruned", PageType::Rich, &rich_doc("one")),
  )
  .await
  .expect("create");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("two"), 1), None)
    .await
    .expect("update 1")
    .expect("updated");
  service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("three"), 2),
    None,
  )
  .await
  .expect("update 2")
  .expect("updated");

  // Age the FIRST revision + its operation beyond the retention window.
  let revs = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  assert_eq!(revs.len(), 2);
  let oldest_rev = revs[1].id.clone();
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{oldest_rev}'"),
  )
  .await;
  exec_sql(
    &worker,
    "UPDATE operation_log SET created_at = '2020-01-01T00:00:00.000Z' WHERE before_revision_id = '"
      .to_string()
      + &oldest_rev
      + "'",
  )
  .await;

  let result = service::prune_recovery_data(&worker).await.expect("prune");
  assert_eq!(result.operations_deleted, 1);
  // The aged revision is rn=2 (not newest) and past the cutoff, and its
  // only referencing operation expired first: it is deleted. The
  // newest revision always survives.
  assert_eq!(result.revisions_deleted, 1);
  let remaining = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].id, revs[0].id);

  shutdown(worker).await;
}

// (15) Diagram extraction (pure): mirrors Bun's unit cases.
#[tokio::test]
async fn count_backlinks_by_target_over_500_ids_chunks_correctly() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let ids: Vec<String> = (0..501).map(|i| pid(1000 + i)).collect();
  let source_id = pid(2000);
  let source2_id = pid(2001);
  let trashed_source_id = pid(2002);

  let mut sql = String::new();
  for (id, deleted) in [
    (&source_id, "NULL"),
    (&source2_id, "NULL"),
    (&trashed_source_id, "'2026-01-01T00:00:00.000Z'"),
  ] {
    sql.push_str(&format!(
      "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version) \
       VALUES ('{id}', 'Src', '[]', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', {deleted}, 1);"
    ));
  }
  for target in &ids {
    sql.push_str(&format!(
      "INSERT INTO page_links (source_id, target_id) VALUES ('{source_id}', '{target}');"
    ));
  }
  // Second living source links the first and the 501st target (the
  // latter sits alone in the second 500-id chunk).
  sql.push_str(&format!(
    "INSERT INTO page_links (source_id, target_id) VALUES ('{source2_id}', '{}');",
    ids[0]
  ));
  sql.push_str(&format!(
    "INSERT INTO page_links (source_id, target_id) VALUES ('{source2_id}', '{}');",
    ids[500]
  ));
  // A trashed source linking the first target must not count.
  sql.push_str(&format!(
    "INSERT INTO page_links (source_id, target_id) VALUES ('{trashed_source_id}', '{}');",
    ids[0]
  ));
  exec_sql(&worker, sql).await;

  let counts = repo::count_backlinks_by_target(&worker, &ids)
    .await
    .expect("counts");
  assert_eq!(
    counts.len(),
    501,
    "every target has at least one living backlink"
  );
  assert_eq!(
    counts.get(&ids[0]),
    Some(&2),
    "first target: two living sources, trashed source excluded"
  );
  assert_eq!(
    counts.get(&ids[500]),
    Some(&2),
    "501st target (second chunk): two living sources"
  );
  assert_eq!(counts.get(&ids[250]), Some(&1));
  assert_eq!(
    counts.get(&ids[499]),
    Some(&1),
    "last target of the first chunk"
  );
  let total: i64 = counts.values().sum();
  assert_eq!(total, 503, "501 + 2 extra living links");

  shutdown(worker).await;
}

// (29) Golden fixture (audit amendment): the Rust service must produce
// the same getPage / listPages / listRevisions / listRecoveryOperations
// responses as the production Bun service for the same deterministic
// set. The fixture (`fixtures/bun_page_responses.json`) was generated
// 2026-12-16 by a temp Bun script outside the repo
// (`D:\Coding\OpenCode\user\tmp\opencode\gen-bun-page-responses.ts`,
// run with `bun run` from the repo root): fresh temp DB, fixed-UUID
// creates through Bun's `createPageCore` in one transaction, one
// `updatePage`, then the four dumps. Normalization is identical on
// both sides: createdAt/updatedAt/capturedAt -> "<timestamp>",
// revision id -> "<revision-id>", operation id -> "<operation-id>"
// (and its before/after revision ids -> "<revision-id>" when
// non-null), listPages pages sorted by id (list order is
// updated_at DESC, which timestamp normalization makes volatile).
// Do not hand-edit the fixture to hide a diff: a failure here is a
// genuine Bun-vs-Rust response difference to report/fix.
