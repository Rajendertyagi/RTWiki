use super::*;

#[tokio::test]
async fn links_backlinks_counts_and_duplicate_rules() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(
    &worker,
    &pid(1),
    "Source",
    PageType::Rich,
    &rich_doc("s"),
    "s",
    None,
    0,
  )
  .await;
  create(
    &worker,
    &pid(2),
    "Target",
    PageType::Rich,
    &rich_doc("t"),
    "t",
    None,
    1,
  )
  .await;
  create(
    &worker,
    &pid(3),
    "Doc",
    PageType::Markdown,
    "md",
    "md",
    None,
    2,
  )
  .await;

  async fn replace_links(worker: &DbWorker, source: String, targets: Vec<String>) {
    submit_page(worker, move |conn| {
      repo::replace_outgoing_links_core(conn, &source, &targets)
    })
    .await
    .expect("replace links");
  }
  replace_links(&worker, pid(1), vec![pid(2)]).await;

  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &pid(1))
      .await
      .expect("targets"),
    [pid(2)]
  );
  let backlinks = repo::list_backlinks(&worker, &pid(2))
    .await
    .expect("backlinks");
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0].id, pid(1));
  assert_eq!(backlinks[0].title, "Source");
  // The JOIN carries each source page's content: the old per-row
  // get_page_core lookup is gone and the value is identical.
  let target = pid(2);
  let joined = submit_page(&worker, move |conn| {
    let rows = repo::list_backlinks_core(conn, &target)?;
    let mut out = Vec::new();
    for (row, content) in rows {
      let stored: String = conn.query_row(
        "SELECT content FROM pages WHERE id = ?1",
        params![&row.id],
        |r| r.get(0),
      )?;
      out.push((row.id, content == stored));
    }
    Ok(out)
  })
  .await
  .expect("joined backlinks");
  assert_eq!(joined.len(), 1);
  assert!(
    joined.iter().all(|(_, same)| *same),
    "JOIN content must equal the stored page content"
  );
  let outgoing = repo::list_outgoing_links(&worker, &pid(1))
    .await
    .expect("outgoing");
  assert_eq!(outgoing.len(), 1);
  assert_eq!(outgoing[0].id, pid(2));

  let counts = repo::count_backlinks_by_target(&worker, &[pid(2), pid(999)])
    .await
    .expect("counts");
  assert_eq!(counts.get(&pid(2)), Some(&1));
  assert!(
    !counts.contains_key(&pid(999)),
    "zero-count targets are absent"
  );

  // Broken link: target need not exist; the living source still lists.
  replace_links(&worker, pid(1), vec![pid(999)]).await;
  let backlinks = repo::list_backlinks(&worker, &pid(999))
    .await
    .expect("backlinks");
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0].id, pid(1));

  // Duplicate of a rich page copies outgoing links.
  replace_links(&worker, pid(1), vec![pid(2)]).await;
  let copy = repo::duplicate_page(&worker, &pid(1), None)
    .await
    .expect("duplicate")
    .expect("copy");
  assert_eq!(copy.title, "Source - Copy");
  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &copy.id)
      .await
      .expect("copy targets"),
    [pid(2)]
  );

  // Duplicate of a non-rich page does NOT copy links (Bun rich-only rule).
  replace_links(&worker, pid(3), vec![pid(2)]).await;
  let doc_copy = repo::duplicate_page(&worker, &pid(3), None)
    .await
    .expect("duplicate doc")
    .expect("copy");
  assert!(
    repo::list_outgoing_link_targets(&worker, &doc_copy.id)
      .await
      .expect("targets")
      .is_empty(),
    "non-rich duplicate must not copy links"
  );

  // Soft-deleting the source removes its outgoing rows (backlink gone).
  repo::soft_delete_page(&worker, &pid(1), "s", RecoveryActor::LocalClient)
    .await
    .expect("trash source");
  let backlinks = repo::list_backlinks(&worker, &pid(2))
    .await
    .expect("backlinks");
  assert!(
    backlinks.iter().all(|b| b.id != pid(1)),
    "trashed source must not list: {backlinks:?}"
  );

  shutdown(worker).await;
}

// (9) Template/snippet flags + identity round-trip; duplicate drops flags.
#[tokio::test]
async fn template_snippet_flags_and_identity() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let flagged = repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(1),
      title: "Tpl".to_string(),
      page_type: PageType::Rich,
      content: rich_doc("tpl"),
      search_content: "tpl".to_string(),
      parent_id: None,
      position: 0,
      icon: Some(NoteIcon::Rocket),
      color: Some(NoteColor::Orange),
      is_template: true,
      is_snippet: true,
    },
  )
  .await
  .expect("create flagged");
  assert_eq!(flagged.icon, Some(NoteIcon::Rocket));
  assert_eq!(flagged.color, Some(NoteColor::Orange));
  create(&worker, &pid(2), "Plain", PageType::Rich, "", "", None, 1).await;

  let templates = repo::list_pages(
    &worker,
    &ListPagesOptions {
      template: true,
      ..Default::default()
    },
  )
  .await
  .expect("templates");
  assert_eq!(titles(&templates.pages), ["Tpl"]);
  let snippets = repo::list_pages(
    &worker,
    &ListPagesOptions {
      snippet: true,
      ..Default::default()
    },
  )
  .await
  .expect("snippets");
  assert_eq!(titles(&snippets.pages), ["Tpl"]);
  let both = repo::list_pages(
    &worker,
    &ListPagesOptions {
      template: true,
      snippet: true,
      ..Default::default()
    },
  )
  .await
  .expect("both flags");
  assert_eq!(titles(&both.pages), ["Tpl"], "flags compose with AND");

  // Identity update: clear icon (Some(None)), set colour; version bumps.
  let updated = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      icon: Some(None),
      color: Some(Some(NoteColor::Cyan)),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("identity update")
  .expect("updated");
  assert_eq!(updated.icon, None);
  assert_eq!(updated.color, Some(NoteColor::Cyan));
  assert_eq!(updated.version, 2);

  // Duplicate: flags NOT copied, icon/colour copied, version copied.
  let copy = repo::duplicate_page(&worker, &pid(1), None)
    .await
    .expect("duplicate")
    .expect("copy");
  assert!(
    !copy.is_template && !copy.is_snippet,
    "flags must not be cloned"
  );
  assert_eq!(copy.icon, None);
  assert_eq!(copy.color, Some(NoteColor::Cyan));
  assert_eq!(copy.version, 2);
  assert_eq!(copy.title, "Tpl - Copy");

  shutdown(worker).await;
}

// (10) Transaction rollback: a failure mid-transaction leaves no
// partial rows (page, search row) behind.
