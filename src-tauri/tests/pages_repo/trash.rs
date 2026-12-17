use super::*;

#[tokio::test]
async fn soft_delete_promotion_and_revision_restore() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "G", PageType::Rich, "", "", None, 0).await;
  create(
    &worker,
    &pid(2),
    "P",
    PageType::Rich,
    &rich_doc("p"),
    "ptext",
    Some(&pid(1)),
    0,
  )
  .await;
  create(
    &worker,
    &pid(3),
    "S",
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
    "C1",
    PageType::Rich,
    "",
    "",
    Some(&pid(2)),
    0,
  )
  .await;
  create(
    &worker,
    &pid(5),
    "C2",
    PageType::Rich,
    "",
    "",
    Some(&pid(2)),
    1,
  )
  .await;
  create(
    &worker,
    &pid(6),
    "C3",
    PageType::Rich,
    "",
    "",
    Some(&pid(2)),
    2,
  )
  .await;

  repo::soft_delete_page(&worker, &pid(2), "ptext", RecoveryActor::LocalClient)
    .await
    .expect("trash P");
  // Children promoted to G at P's former position, order preserved.
  let g_children = repo::list_child_refs(&worker, Some(&pid(1)))
    .await
    .expect("G children");
  let order: Vec<&str> = g_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(
    order,
    [
      pid(4).as_str(),
      pid(5).as_str(),
      pid(6).as_str(),
      pid(3).as_str()
    ]
  );

  // Revision captured with children snapshot; latest finder locates it.
  let revision = repo::find_latest_pre_delete_revision(&worker, &pid(2))
    .await
    .expect("find revision")
    .expect("revision exists");
  assert_eq!(revision.capture_kind, RevisionCaptureKind::BeforeSoftDelete);
  let children: Vec<ChildSnapshot> =
    serde_json::from_str(revision.children_snapshot.as_deref().expect("snapshot"))
      .expect("parse children");
  assert_eq!(children.len(), 3);
  assert_eq!(children[0].id, pid(4));

  // Restore Path A: P returns under G at 0, children reclaimed in order.
  let restored = repo::restore_page(
    &worker,
    &pid(2),
    RestorePageCoreOptions {
      revision: Some(revision.clone()),
      children: Some(children.clone()),
      links: Some(vec![]),
      search_content: Some("ptext".to_string()),
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.parent_id, Some(pid(1)));
  assert_eq!(restored.position, 0);
  let p_children = repo::list_child_refs(&worker, Some(&pid(2)))
    .await
    .expect("P children");
  let order: Vec<&str> = p_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(5).as_str(), pid(6).as_str()]);
  assert_eq!(search_row(&worker, &pid(2)).await.expect("row").1, "ptext");

  // Trash again, move the LAST promoted child C3 away (ineligible now;
  // moving an earlier sibling would reindex and bump C1/C2's
  // structure_version, making them ineligible too — Bun semantics),
  // restore: C3 stays put, C1/C2 are reclaimed.
  repo::soft_delete_page(&worker, &pid(2), "ptext", RecoveryActor::LocalClient)
    .await
    .expect("trash P again");
  repo::move_page(&worker, &pid(6), None, 0)
    .await
    .expect("move C3 to root");
  let revision2 = repo::find_latest_pre_delete_revision(&worker, &pid(2))
    .await
    .expect("find revision 2")
    .expect("revision 2 exists");
  let children2: Vec<ChildSnapshot> =
    serde_json::from_str(revision2.children_snapshot.as_deref().expect("snapshot"))
      .expect("parse children 2");
  repo::restore_page(
    &worker,
    &pid(2),
    RestorePageCoreOptions {
      revision: Some(revision2),
      children: Some(children2),
      links: Some(vec![]),
      search_content: Some("ptext".to_string()),
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore 2")
  .expect("restored 2");
  let c3 = repo::get_page(&worker, &pid(6))
    .await
    .expect("get C3")
    .expect("C3 exists");
  assert_eq!(c3.parent_id, None, "moved child must not be reclaimed");
  let p_children = repo::list_child_refs(&worker, Some(&pid(2)))
    .await
    .expect("P children 2");
  let order: Vec<&str> = p_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(5).as_str()]);

  // Legacy Path B: pre-015 style trash (no revision, no search row).
  create(
    &worker,
    &pid(9),
    "Legacy",
    PageType::Rich,
    &rich_doc("legacy"),
    "legacytext",
    None,
    50,
  )
  .await;
  exec_sql(
    &worker,
    &format!("DELETE FROM search_index WHERE page_id = '{}'", pid(9)),
  )
  .await;
  exec_sql(
    &worker,
    &format!(
      "UPDATE pages SET deleted_at = '2026-01-01T00:00:00.000Z' WHERE id = '{}'",
      pid(9)
    ),
  )
  .await;
  let restored = repo::restore_page(
    &worker,
    &pid(9),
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
  .expect("legacy restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(
    search_row(&worker, &pid(9)).await.expect("row").1,
    restored.content
  );
  // Appended at the end of the root siblings.
  let roots = repo::list_child_refs(&worker, None).await.expect("roots");
  assert_eq!(roots.last().expect("last root").id, pid(9));

  shutdown(worker).await;
}

// (13) Permanent delete purges history, logs one event, removes rows.
#[tokio::test]
async fn permanent_delete_purges_and_logs() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(
    &worker,
    &pid(1),
    "Doomed",
    PageType::Rich,
    &rich_doc("d"),
    "dtext",
    None,
    0,
  )
  .await;
  // Fabricate history referencing the page.
  submit_page(&worker, |conn| {
    repo::insert_revision_core(
      conn,
      &RevisionSnapshot {
        id: pid(50),
        page_id: pid(1),
        version: 1,
        title: "Doomed".to_string(),
        content: rich_doc("d"),
        page_type: PageType::Rich,
        parent_id: None,
        position: 0,
        search_content: Some("dtext".to_string()),
        children_snapshot: Some("[]".to_string()),
        links_snapshot: Some("[]".to_string()),
        capture_kind: RevisionCaptureKind::BeforeUpdate,
        actor: Some(RecoveryActor::LocalClient),
        captured_at: "2026-01-01T00:00:00.000Z".to_string(),
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
        icon: None,
        color: None,
        is_template: false,
        is_snippet: false,
      },
    )?;
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(51),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(50)),
        after_revision_id: None,
        actor: Some(RecoveryActor::LocalClient),
        status: OperationStatus::Committed,
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
      },
    )
  })
  .await
  .expect("fabricate history");

  // Living pages cannot be permanently deleted.
  let refused = repo::permanently_delete_page(&worker, &pid(1), RecoveryActor::LocalClient)
    .await
    .expect("permanent delete living");
  assert!(!refused);

  repo::soft_delete_page(&worker, &pid(1), "dtext", RecoveryActor::LocalClient)
    .await
    .expect("trash");
  let deleted = repo::permanently_delete_page(&worker, &pid(1), RecoveryActor::LocalClient)
    .await
    .expect("permanent delete");
  assert!(deleted);
  assert_eq!(
    count_sql(
      &worker,
      &format!("SELECT COUNT(*) FROM pages WHERE id = '{}'", pid(1))
    )
    .await,
    0
  );
  assert_eq!(
    count_sql(
      &worker,
      &format!(
        "SELECT COUNT(*) FROM page_revisions WHERE page_id = '{}'",
        pid(1)
      )
    )
    .await,
    0
  );
  assert_eq!(
    count_sql(
      &worker,
      &format!(
        "SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}'",
        pid(1)
      )
    )
    .await,
    1
  );
  assert_eq!(
    count_sql(&worker, &format!("SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}' AND operation_kind = 'page.permanent_delete'", pid(1))).await,
    1
  );
  assert!(search_row(&worker, &pid(1)).await.is_none());

  shutdown(worker).await;
}

// (14) Retention prune: expired ops deleted, newest revision kept,
// referenced revisions survive.
#[tokio::test]
async fn restore_living_page_core_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = create(
    &worker,
    &pid(1),
    "UndoMe",
    PageType::Rich,
    &rich_doc("orig"),
    "origword",
    None,
    0,
  )
  .await;
  let original_created = page.created_at.clone();
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      content: Some(rich_doc("newer")),
      search_content: Some("newword".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("update");

  let revision = RevisionSnapshot {
    id: pid(50),
    page_id: pid(1),
    version: 1,
    title: "UndoMe".to_string(),
    content: rich_doc("orig"),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some("origword".to_string()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::LocalClient),
    captured_at: "2026-01-01T00:00:00.000Z".to_string(),
    created_at: original_created.clone(),
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  let restored = submit_page(&worker, move |conn| {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let inner = repo::restore_living_page_core(
      conn,
      &pid(1),
      &RestoreLivingPageCoreOptions {
        revision,
        links: vec![],
        search_content: "origword".to_string(),
      },
    );
    match inner {
      Ok(v) => {
        conn.execute_batch("COMMIT")?;
        Ok(v)
      }
      Err(e) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(e)
      }
    }
  })
  .await
  .expect("restore living")
  .expect("restored page");
  assert_eq!(restored.content, rich_doc("orig"));
  assert_eq!(
    restored.version, 3,
    "undo bumps version so stale writers conflict"
  );
  assert_eq!(restored.created_at, original_created);
  assert_eq!(
    search_row(&worker, &pid(1)).await.expect("row").1,
    "origword"
  );

  // A trashed page is not a living-restore target.
  repo::soft_delete_page(&worker, &pid(1), "origword", RecoveryActor::LocalClient)
    .await
    .expect("trash");
  let revision2 = RevisionSnapshot {
    id: pid(51),
    page_id: pid(1),
    version: 3,
    title: "UndoMe".to_string(),
    content: rich_doc("orig"),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some("origword".to_string()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::LocalClient),
    captured_at: "2026-01-01T00:00:00.000Z".to_string(),
    created_at: original_created,
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  let none = submit_page(&worker, move |conn| {
    repo::restore_living_page_core(
      conn,
      &pid(1),
      &RestoreLivingPageCoreOptions {
        revision: revision2,
        links: vec![],
        search_content: "origword".to_string(),
      },
    )
  })
  .await
  .expect("restore living trashed");
  assert!(none.is_none());

  shutdown(worker).await;
}

// DTO validation spot-checks at the integration level (full matrix in
// models unit tests): CreatePageInput rules gate service entry points.
