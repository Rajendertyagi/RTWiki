use super::*;

#[tokio::test]
async fn prune_retention_pass() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Pruned", PageType::Rich, "", "", None, 0).await;
  let revision = |id: String, captured: &str| RevisionSnapshot {
    id,
    page_id: pid(1),
    version: 1,
    title: "Pruned".to_string(),
    content: String::new(),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some(String::new()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::System),
    captured_at: captured.to_string(),
    created_at: "2026-01-01T00:00:00.000Z".to_string(),
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  submit_page(&worker, move |conn| {
    for (n, captured) in [
      (60u32, "2020-01-01T00:00:00.000Z"),
      (61, "2020-06-01T00:00:00.000Z"),
      (62, "2026-01-01T00:00:00.000Z"),
    ] {
      repo::insert_revision_core(conn, &revision(pid(n), captured))?;
    }
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(70),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(60)),
        after_revision_id: None,
        actor: Some(RecoveryActor::System),
        status: OperationStatus::Committed,
        created_at: "2020-01-01T00:00:00.000Z".to_string(),
      },
    )?;
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(71),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(62)),
        after_revision_id: None,
        actor: Some(RecoveryActor::System),
        status: OperationStatus::Committed,
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
      },
    )
  })
  .await
  .expect("fabricate prune fixtures");

  // Cutoff after the old operation; cap 1 per page. The old operation
  // (referencing rev 60) expires first, freeing rev 60; rev 61 is past
  // the cap and unreferenced; rev 62 is newest AND referenced by the
  // surviving operation. Expect: 1 operation, 2 revisions deleted.
  let result = repo::prune_recovery_data(&worker, "2021-01-01T00:00:00.000Z", 1)
    .await
    .expect("prune");
  assert_eq!(result.operations_deleted, 1);
  assert_eq!(result.revisions_deleted, 2);
  let remaining = repo::list_revisions(&worker, &pid(1), 10)
    .await
    .expect("revisions");
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].id, pid(62));
  let ops = repo::list_operations(&worker, 10)
    .await
    .expect("operations");
  assert_eq!(ops.len(), 1);
  assert_eq!(ops[0].id, pid(71));

  shutdown(worker).await;
}

// (15) nextChildPosition over the living set only.
