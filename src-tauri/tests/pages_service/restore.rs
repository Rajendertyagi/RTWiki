use super::*;

#[tokio::test]
async fn single_restore_expired_and_living_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Doc", PageType::Rich, &rich_doc("orig")),
  )
  .await
  .expect("create");
  service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("newer"), 1),
    None,
  )
  .await
  .expect("update")
  .expect("updated");

  // Living-page undo to the before_update revision.
  let revs = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  let undo = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revs[0].id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("undo")
  .expect("undone");
  assert_eq!(undo.content, rich_doc("orig"));
  assert_eq!(undo.version, 3, "undo bumps the version");
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRevisionRestore);
  // The undo itself captured a before_restore revision.
  let revs = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);
  assert_eq!(revs[0].content, rich_doc("newer"));

  // require_trashed on a living page: refused, no mutation.
  let refused = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: None,
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect("refused restore");
  assert!(refused.is_none());

  // Expired revision: 410 with no mutation (trash first, then age the
  // pre-delete snapshot past the 30-day retention window).
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash");
  let pre_delete = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let ops_before = count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await;
  let revs_before = count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await;
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{pre_delete}'"),
  )
  .await;
  let err = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(pre_delete.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect_err("expired restore must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");
  assert!(
    service::get_page(&worker, &page.id)
      .await
      .expect("get")
      .is_none(),
    "still trashed"
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await,
    ops_before
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    revs_before
  );

  // A revision belonging to a different page is also 410.
  let other = service::create_page(
    &worker,
    &create_input("Other", PageType::Rich, &rich_doc("o")),
  )
  .await
  .expect("other");
  let err = service::restore_page(
    &worker,
    &other.id,
    &ServiceRestorePageInput {
      revision_id: Some(pre_delete),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect_err("wrong-page revision must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");

  shutdown(worker).await;
}

// (9b) The trash restore resolves the newest snapshot inside the SAME job
// as the restore. A prune that runs between what used to be two jobs can no
// longer turn a would-be restore into a spurious 410.
#[tokio::test]
async fn latest_snapshot_restore_resolves_and_restores_in_one_job() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Doc", PageType::Rich, &rich_doc("orig")),
  )
  .await
  .expect("create");
  service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("newer"), 1),
    None,
  )
  .await
  .expect("update")
  .expect("updated");
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash");

  // The old route resolved the snapshot in one job...
  let stale = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  // ...and a concurrent prune could delete it before the restore job.
  exec_sql(
    &worker,
    format!("DELETE FROM page_revisions WHERE id = '{stale}'"),
  )
  .await;
  let err = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(stale),
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect_err("the two-step path 410s once the snapshot is gone");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");

  // The one-job entry point looks the snapshot up after the prune and
  // restores instead (legacy fallback: no eligible snapshot remains).
  let restored = service::restore_page_from_latest_snapshot(&worker, &page.id, None)
    .await
    .expect("one-job restore")
    .expect("restored");
  assert_eq!(restored.id, page.id);
  assert_eq!(restored.content, rich_doc("newer"));
  assert!(service::get_page(&worker, &page.id)
    .await
    .expect("get")
    .is_some());

  shutdown(worker).await;
}

// (9c) A title-only update computes the searchable text once: the stored
// search row and the captured before_update revision both carry the full
// extraction of the unchanged content.
#[tokio::test]
async fn template_create_copies_and_refuses() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(
    &worker,
    &create_input("Target", PageType::Rich, &rich_doc("t")),
  )
  .await
  .expect("target");
  let mut tpl_in = create_input(
    "Tpl",
    PageType::Rich,
    &rich_link_doc(&target.id, "see ", "the target"),
  );
  tpl_in.icon = Some(NoteIcon::Star);
  tpl_in.color = Some(NoteColor::Teal);
  tpl_in.is_template = Some(true);
  let template = service::create_page(&worker, &tpl_in)
    .await
    .expect("template");

  let mut from_tpl = create_input(
    "FromTpl",
    PageType::Markdown,
    "client markdown that must lose",
  );
  from_tpl.template_id = Some(template.id.clone());
  from_tpl.icon = Some(NoteIcon::Rocket);
  let created = service::create_page(&worker, &from_tpl)
    .await
    .expect("create from template");
  assert_eq!(
    created.title, "FromTpl",
    "title always comes from the input"
  );
  assert_eq!(
    created.page_type,
    PageType::Rich,
    "type comes from the template"
  );
  assert_eq!(created.content, template.content, "content copied verbatim");
  assert_eq!(
    created.icon,
    Some(NoteIcon::Star),
    "icon comes from the template"
  );
  assert_eq!(created.color, Some(NoteColor::Teal));
  assert!(!created.is_template, "the copy is not itself a template");
  // Outgoing links are indexed from the copied rich content.
  let targets = repo::list_outgoing_link_targets(&worker, &created.id)
    .await
    .expect("targets");
  assert_eq!(targets, std::slice::from_ref(&target.id));

  // Missing / non-template / trashed template ids all refuse with the
  // same message and create nothing.
  for bad_id in [pid(999), target.id.clone()] {
    let mut input = create_input("Nope", PageType::Rich, "");
    input.template_id = Some(bad_id);
    let err = service::create_page(&worker, &input)
      .await
      .expect_err("bad template");
    assert!(
      matches!(&err, PageError::PageValidation(m) if m == "The selected template is not available."),
      "got {err:?}"
    );
  }
  service::soft_delete_page(&worker, &template.id, None)
    .await
    .expect("trash template");
  let mut input = create_input("Nope2", PageType::Rich, "");
  input.template_id = Some(template.id.clone());
  let err = service::create_page(&worker, &input)
    .await
    .expect_err("trashed template");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM pages WHERE title = 'Nope2'").await,
    0
  );

  shutdown(worker).await;
}

// (11) Conversion pairs and transforms.
#[tokio::test]
async fn soft_delete_promotion_and_restore_service() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(
    &worker,
    &create_input("Target", PageType::Rich, &rich_doc("t")),
  )
  .await
  .expect("target");
  let mk = |title: &str, parent: Option<String>, content: String| {
    let mut input = create_input(title, PageType::Rich, &content);
    input.parent_id = parent;
    input
  };
  let g = service::create_page(&worker, &mk("G", None, rich_doc("g")))
    .await
    .expect("G");
  let p = service::create_page(
    &worker,
    &mk(
      "P",
      Some(g.id.clone()),
      rich_link_doc(&target.id, "see ", "target"),
    ),
  )
  .await
  .expect("P");
  let s = service::create_page(&worker, &mk("S", Some(g.id.clone()), rich_doc("s")))
    .await
    .expect("S");
  let c1 = service::create_page(&worker, &mk("C1", Some(p.id.clone()), rich_doc("c1")))
    .await
    .expect("C1");
  let c2 = service::create_page(&worker, &mk("C2", Some(p.id.clone()), rich_doc("c2")))
    .await
    .expect("C2");

  assert_eq!(
    service::list_backlinks(&worker, &target.id)
      .await
      .expect("backlinks")
      .len(),
    1
  );

  assert!(service::soft_delete_page(&worker, &p.id, None)
    .await
    .expect("trash P"));
  // Children promoted to G at P's former position, order preserved.
  let children = repo::list_child_refs(&worker, Some(&g.id))
    .await
    .expect("G children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [c1.id.as_str(), c2.id.as_str(), s.id.as_str()]);
  // Outgoing links die with the source; search row removed.
  assert!(service::list_backlinks(&worker, &target.id)
    .await
    .expect("backlinks")
    .is_empty());
  assert!(search_row(&worker, &p.id).await.is_none());

  // Normal trash restore resolves the newest pre-delete snapshot.
  let revision_id = service::latest_pre_delete_revision_id(&worker, &p.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &p.id,
    &ServiceRestorePageInput {
      revision_id: Some(revision_id),
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.parent_id, Some(g.id.clone()));
  assert_eq!(restored.position, 0);
  let children = repo::list_child_refs(&worker, Some(&p.id))
    .await
    .expect("P children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [c1.id.as_str(), c2.id.as_str()]);
  assert_eq!(
    service::list_backlinks(&worker, &target.id)
      .await
      .expect("backlinks")
      .len(),
    1
  );
  assert!(search_row(&worker, &p.id).await.is_some());

  // The restore logged page.revision.restore with a before_restore capture.
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRevisionRestore);
  let revs = service::list_page_revisions(&worker, &p.id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);

  shutdown(worker).await;
}

// (19) Legacy (pre-015) trash restore through the service fallback.
#[tokio::test]
async fn legacy_trash_restore_service() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let id = pid(950);
  let content = rich_doc("LEGACY_TRASH_NEEDLE");
  exec_sql(
    &worker,
    format!(
      "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version)
       VALUES ('{id}', 'Legacy page', '{}', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 1)",
      content.replace('\'', "''")
    ),
  )
  .await;

  let restored = service::restore_page(
    &worker,
    &id,
    &ServiceRestorePageInput {
      revision_id: None,
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect("legacy restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(restored.created_at, "2026-01-01T00:00:00.000Z");
  assert_eq!(restored.content, content);
  // Search row recreated from the stored content.
  let found = service::list_pages(
    &worker,
    &ListPagesOptions {
      search: Some("LEGACY_TRASH_NEEDLE".to_string()),
      ..Default::default()
    },
  )
  .await
  .expect("search");
  assert_eq!(found.pages.len(), 1);
  // Legacy restore logs page.restore (no revision).
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRestore);
  // The undo capture reuses the same extraction as the restore itself.
  let revs = service::list_page_revisions(&worker, &id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);
  assert_eq!(
    revs[0].search_content.as_deref(),
    Some(
      rtwiki_lib::features::pages::search::extract_searchable_content(&PageType::Rich, &content)
        .as_str()
    )
  );

  shutdown(worker).await;
}

// (20) Duplicate through the service: search recomputed, links copied
// for rich pages, flags cleared (repo rules exercised end-to-end).
#[tokio::test]
async fn restore_identity_overwrite_rule() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mut input = create_input("Ident", PageType::Rich, &rich_doc("x"));
  input.icon = Some(NoteIcon::Star);
  let page = service::create_page(&worker, &input).await.expect("create");
  // Change icon to rocket (revision captures star), then trash
  // (pre-delete snapshot captures rocket).
  service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 1,
      icon: Some(Some(NoteIcon::Rocket)),
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("icon update")
  .expect("updated");
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash");

  // Simulate the row's identity diverging while trashed.
  exec_sql(
    &worker,
    format!("UPDATE pages SET icon = 'note' WHERE id = '{}'", page.id),
  )
  .await;

  // Normal trash restore (require_trashed): identity NOT overwritten.
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revision_id),
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect("normal restore")
  .expect("restored");
  assert_eq!(
    restored.icon,
    Some(NoteIcon::Note),
    "normal restore keeps the row identity"
  );

  // Trash again (snapshot captures 'note'), diverge the row to star,
  // then an explicit revision restore overwrites back to 'note'.
  service::soft_delete_page(&worker, &page.id, None)
    .await
    .expect("trash again");
  exec_sql(
    &worker,
    format!("UPDATE pages SET icon = 'star' WHERE id = '{}'", page.id),
  )
  .await;
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revision_id),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("explicit restore")
  .expect("restored");
  assert_eq!(
    restored.icon,
    Some(NoteIcon::Note),
    "explicit restore overwrites identity from the snapshot"
  );

  shutdown(worker).await;
}

// (23) Living-page undo derives outgoing links only from rich
// revisions: a non-rich (HTML) revision re-indexes its own search text
// and writes no link rows, while a rich revision still restores its
// links (the same rule create/update use).
#[tokio::test]
async fn living_undo_gates_link_extraction_on_revision_page_type() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // --- Non-rich revision (HTML): the undo restores content and search
  // text, and page_links stays empty.
  let html_a = json!({"version":3,"html":"<p>alpha words</p>","jsEnabled":false}).to_string();
  let html_b = json!({"version":3,"html":"<p>beta words</p>","jsEnabled":false}).to_string();
  let html_page = service::create_page(&worker, &create_input("Html", PageType::Html, &html_a))
    .await
    .expect("html create");
  let original_search = search_row(&worker, &html_page.id)
    .await
    .expect("html search row")
    .1;
  assert_eq!(
    original_search,
    rtwiki_lib::features::pages::search::extract_searchable_content(&PageType::Html, &html_a)
  );
  service::update_page(&worker, &html_page.id, &update_input(&html_b, 1), None)
    .await
    .expect("html update")
    .expect("updated");
  let revs = service::list_page_revisions(&worker, &html_page.id, None)
    .await
    .expect("html revs");
  assert_eq!(revs[0].page_type, PageType::Html);
  let undone = service::restore_page(
    &worker,
    &html_page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revs[0].id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("html undo")
  .expect("undone");
  assert_eq!(undone.content, html_a);
  assert_eq!(undone.page_type, PageType::Html);
  assert!(
    repo::list_outgoing_link_targets(&worker, &html_page.id)
      .await
      .expect("html links")
      .is_empty(),
    "a non-rich revision must not derive links"
  );
  assert_eq!(
    search_row(&worker, &html_page.id)
      .await
      .expect("html search row after undo")
      .1,
    original_search,
    "the undo re-indexes the revision's own text, unchanged"
  );

  // --- Rich revision: the undo still derives its internal links.
  let target = service::create_page(
    &worker,
    &create_input("Target", PageType::Rich, &rich_doc("t")),
  )
  .await
  .expect("target");
  let linked_content = rich_link_doc(&target.id, "see ", "the target");
  let rich_page = service::create_page(
    &worker,
    &create_input("Rich", PageType::Rich, &linked_content),
  )
  .await
  .expect("rich create");
  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &rich_page.id)
      .await
      .expect("rich links"),
    std::slice::from_ref(&target.id)
  );
  service::update_page(
    &worker,
    &rich_page.id,
    &update_input(&rich_doc("no links"), 1),
    None,
  )
  .await
  .expect("rich update")
  .expect("updated");
  assert!(repo::list_outgoing_link_targets(&worker, &rich_page.id)
    .await
    .expect("cleared links")
    .is_empty());
  let revs = service::list_page_revisions(&worker, &rich_page.id, None)
    .await
    .expect("rich revs");
  assert_eq!(revs[0].page_type, PageType::Rich);
  let undone = service::restore_page(
    &worker,
    &rich_page.id,
    &ServiceRestorePageInput {
      revision_id: Some(revs[0].id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("rich undo")
  .expect("undone");
  assert_eq!(undone.content, linked_content);
  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &rich_page.id)
      .await
      .expect("rich links after undo"),
    std::slice::from_ref(&target.id),
    "a rich revision undo still derives its links"
  );

  shutdown(worker).await;
}

// (22) Audit FIX 1 at the service layer: JSON null clears identity,
// omitted leaves it untouched, a value sets it — for icon and colour
// independently. Inputs are deserialized from JSON so the double-option
// deserializer is exercised end to end.
