use super::*;

#[tokio::test]
async fn create_update_revision_and_operation_chain() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Doc", PageType::Rich, &rich_doc("v1 words")),
  )
  .await
  .expect("create");
  assert_eq!(page.version, 1);
  assert_eq!(
    search_row(&worker, &page.id).await.expect("row").1,
    "v1 words"
  );

  let updated = service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("v2 words"), 1),
    None,
  )
  .await
  .expect("update 1")
  .expect("updated");
  assert_eq!(updated.version, 2);

  let revisions = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions");
  assert_eq!(revisions.len(), 1);
  let rev1 = &revisions[0];
  assert_eq!(rev1.capture_kind, RevisionCaptureKind::BeforeUpdate);
  assert_eq!(rev1.actor, Some(RecoveryActor::LocalClient));
  assert_eq!(rev1.content, rich_doc("v1 words"));
  assert_eq!(rev1.version, 1);
  assert_eq!(rev1.search_content.as_deref(), Some("v1 words"));

  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(ops.len(), 1);
  assert_eq!(ops[0].operation_kind, OperationKind::PageUpdate);
  assert_eq!(ops[0].target_page_id.as_deref(), Some(page.id.as_str()));
  assert_eq!(ops[0].before_revision_id.as_deref(), Some(rev1.id.as_str()));
  assert_eq!(ops[0].after_revision_id, None);
  assert_eq!(ops[0].actor, Some(RecoveryActor::LocalClient));

  // Second update (as the AI actor): the chain rule stamps rev2 as
  // op1's after_revision_id.
  service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("v3 words"), 2),
    Some(RecoveryActor::Ai),
  )
  .await
  .expect("update 2")
  .expect("updated 2");

  let revisions = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions");
  assert_eq!(revisions.len(), 2);
  assert_eq!(revisions[0].content, rich_doc("v2 words"));
  assert_eq!(revisions[0].actor, Some(RecoveryActor::Ai));
  let ops = service::list_recovery_operations(&worker, 10)
    .await
    .expect("ops");
  assert_eq!(ops.len(), 2);
  assert_eq!(
    ops[0].before_revision_id.as_deref(),
    Some(revisions[0].id.as_str())
  );
  assert_eq!(
    ops[1].after_revision_id.as_deref(),
    Some(revisions[0].id.as_str())
  );
  assert_eq!(ops[0].actor, Some(RecoveryActor::Ai));

  // No-field write: no revision, no operation, no version bump.
  let noop = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 3,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("noop")
  .expect("noop returns page");
  assert_eq!(noop.version, 3);
  assert_eq!(
    service::list_page_revisions(&worker, &page.id, None)
      .await
      .expect("revisions")
      .len(),
    2,
    "no-op must not capture a revision"
  );

  // Missing page updates to None.
  let missing = service::update_page(&worker, &pid(999), &update_input(&rich_doc("x"), 1), None)
    .await
    .expect("missing update");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (2) CAS conflict on update and on diagram edit: no partial writes.
#[tokio::test]
async fn cas_conflict_update_and_diagram_edit_leave_no_writes() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = json!([
    {"type":"paragraph","content":[{"type":"text","text":"prose token"}]},
    {"type":"diagram","content":"graph TD\n A --> B"}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("CAS", PageType::Rich, &content))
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
  // Restore the diagram content at version 3 for the edit checks.
  let page = service::get_page(&worker, &page.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(page.version, 2);

  let revs_before = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs")
    .len();
  let ops_before = service::list_recovery_operations(&worker, 50)
    .await
    .expect("ops")
    .len();
  let search_before = search_row(&worker, &page.id).await.expect("row");

  // Stale update: VersionConflict with Bun's exact message; nothing stored.
  let err = service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("stale"), 1),
    None,
  )
  .await
  .expect_err("stale update must conflict");
  assert!(
    matches!(
      err,
      PageError::VersionConflict {
        expected: 1,
        actual: 2
      }
    ),
    "got {err:?}"
  );
  assert_eq!(
    format!("{err}"),
    "Page version conflict: write expected version 1, stored version is 2"
  );
  let after = service::get_page(&worker, &page.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(after.content, rich_doc("newer"));
  assert_eq!(after.version, 2);
  assert_eq!(
    service::list_page_revisions(&worker, &page.id, None)
      .await
      .expect("revs")
      .len(),
    revs_before,
    "a 409 must leave no revision behind"
  );
  assert_eq!(
    service::list_recovery_operations(&worker, 50)
      .await
      .expect("ops")
      .len(),
    ops_before,
    "a 409 must leave no operation row behind"
  );
  assert_eq!(
    search_row(&worker, &page.id).await.expect("row"),
    search_before
  );

  // Diagram edit with a stale version: same atomic refusal.
  let diagram_page = service::create_page(&worker, &create_input("Diag", PageType::Rich, &content))
    .await
    .expect("create diagram page");
  service::edit_diagram_source(
    &worker,
    &diagram_page.id,
    0,
    "graph LR\n X --> Y",
    None,
    diagram_page.version,
  )
  .await
  .expect("first edit");
  let snapshot = service::get_page(&worker, &diagram_page.id)
    .await
    .expect("get")
    .expect("exists");
  let revs = service::list_page_revisions(&worker, &diagram_page.id, None)
    .await
    .expect("revs")
    .len();
  let search = search_row(&worker, &diagram_page.id).await.expect("row");
  let err = service::edit_diagram_source(
    &worker,
    &diagram_page.id,
    0,
    "graph TD\n stale",
    None,
    diagram_page.version,
  )
  .await
  .expect_err("stale diagram edit must conflict");
  assert!(
    matches!(err, PageError::VersionConflict { .. }),
    "got {err:?}"
  );
  let after = service::get_page(&worker, &diagram_page.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(after.content, snapshot.content);
  assert_eq!(after.version, snapshot.version);
  assert_eq!(
    service::list_page_revisions(&worker, &diagram_page.id, None)
      .await
      .expect("revs")
      .len(),
    revs
  );
  assert_eq!(
    search_row(&worker, &diagram_page.id).await.expect("row"),
    search
  );

  shutdown(worker).await;
}

// (3) Hierarchy invariants at the service layer.
