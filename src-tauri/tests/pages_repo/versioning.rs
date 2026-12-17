use super::*;

#[tokio::test]
async fn version_cas_succeeds_conflicts_and_noops() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = create(
    &worker,
    &pid(1),
    "CAS",
    PageType::Rich,
    &rich_doc("v1"),
    "v1word",
    None,
    0,
  )
  .await;
  assert_eq!(page.version, 1);

  let updated = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      content: Some(rich_doc("v2")),
      search_content: Some("v2word".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("update")
  .expect("updated");
  assert_eq!(updated.version, 2);
  assert_eq!(updated.content, rich_doc("v2"));

  // Stale writer: rejected whole — no field stored, nothing re-indexed.
  let err = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      title: Some("Stale Title".to_string()),
      content: Some(rich_doc("stale")),
      search_content: Some("staleword".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect_err("stale write must conflict");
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
  assert!(format!("{err}").contains("expected version 1"), "{err}");
  let after = repo::get_page(&worker, &pid(1))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(after.title, "CAS");
  assert_eq!(after.content, rich_doc("v2"));
  assert_eq!(after.version, 2);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "v2word");

  // No-field write is a no-op: same version, no bump.
  let noop = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      version: 2,
      ..Default::default()
    },
  )
  .await
  .expect("noop update")
  .expect("noop returns page");
  assert_eq!(noop.version, 2);

  // Missing page updates to None (Bun updatePageCore contract).
  let missing = repo::update_page(
    &worker,
    &pid(999),
    UpdatePageCoreFields {
      title: Some("x".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("missing update");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (5) structure_version: unchanged on content-only update, +1 exactly
// on parent/position change (never +2 for a cross-parent move).
#[tokio::test]
async fn structure_version_only_on_parent_or_position_change() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P", PageType::Rich, "", "", None, 0).await;
  create(
    &worker,
    &pid(2),
    "A",
    PageType::Rich,
    &rich_doc("a"),
    "a",
    Some(&pid(1)),
    0,
  )
  .await;
  create(
    &worker,
    &pid(3),
    "B",
    PageType::Rich,
    &rich_doc("b"),
    "b",
    Some(&pid(1)),
    1,
  )
  .await;
  create(
    &worker,
    &pid(4),
    "C",
    PageType::Rich,
    &rich_doc("c"),
    "c",
    Some(&pid(1)),
    2,
  )
  .await;

  // Content-only update: structure_version untouched, version bumps.
  repo::update_page(
    &worker,
    &pid(2),
    UpdatePageCoreFields {
      content: Some(rich_doc("a2")),
      search_content: Some("a2".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("content update");
  assert_eq!(
    repo::get_structure_version(&worker, &pid(2))
      .await
      .expect("sv"),
    0
  );
  let a = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(a.version, 2);
  assert_eq!(a.structure_version, 0);

  // Same-parent reorder A: 0 -> 2. A, B, C each shift once (+1 each);
  // version does NOT bump on a same-parent move (Bun reindex path).
  repo::move_page(&worker, &pid(2), Some(&pid(1)), 2)
    .await
    .expect("same-parent move");
  for (id, expected_sv) in [(&pid(2), 1), (&pid(3), 1), (&pid(4), 1)] {
    assert_eq!(
      repo::get_structure_version(&worker, id).await.expect("sv"),
      expected_sv,
      "sv for {id}"
    );
  }
  let a = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(a.version, 2, "same-parent move must not bump version");
  assert_eq!(a.position, 2);

  // Cross-parent move A -> root: exactly +1 structure_version (2 total,
  // not 3), version +1.
  repo::move_page(&worker, &pid(2), None, 0)
    .await
    .expect("cross-parent move");
  assert_eq!(
    repo::get_structure_version(&worker, &pid(2))
      .await
      .expect("sv"),
    2
  );
  let a = repo::get_page(&worker, &pid(2))
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(a.version, 3);
  assert_eq!(a.parent_id, None);

  shutdown(worker).await;
}

// (6) search_index maintenance: upsert on create/update, delete on
// soft/permanent delete, reindex recreates without touching version.
#[tokio::test]
async fn transaction_rollback_leaves_no_partial_rows() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Keeper", PageType::Rich, "", "", None, 0).await;
  let before = count_sql(&worker, "SELECT COUNT(*) FROM pages").await;

  // One submitted unit: create a page, then fail with a self-move.
  // The whole unit must roll back.
  let new_id = pid(2);
  let outcome = submit_page(&worker, move |conn| {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let inner: Result<(), PageError> = (|| {
      repo::create_page_core(
        conn,
        &CreatePageCoreArgs {
          id: new_id.clone(),
          title: "Doomed".to_string(),
          page_type: PageType::Rich,
          content: String::new(),
          search_content: "doomed".to_string(),
          parent_id: None,
          position: 1,
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        },
      )?;
      repo::move_page_core(conn, &new_id, Some(&new_id.clone()), 0)?;
      Ok(())
    })();
    match inner {
      Ok(()) => {
        conn.execute_batch("COMMIT")?;
        Ok(())
      }
      Err(err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(err)
      }
    }
  })
  .await;
  assert!(
    matches!(outcome, Err(PageError::Hierarchy { status: 400, .. })),
    "self-move must fail the unit: {outcome:?}"
  );
  assert!(
    repo::get_page(&worker, &pid(2))
      .await
      .expect("get")
      .is_none(),
    "rolled-back page must not exist"
  );
  assert!(
    search_row(&worker, &pid(2)).await.is_none(),
    "rolled-back search row must not exist"
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM pages").await,
    before
  );

  shutdown(worker).await;
}

/// (10b) A failed `COMMIT` inside `duplicate_page_core` (here: a deferred
/// foreign key checked at commit time, created by a trigger on the copy's
/// search row) must roll back every write of the unit and leave the
/// worker connection in autocommit, ready for the next job.
#[tokio::test]
async fn duplicate_commit_failure_rolls_back_and_leaves_connection_usable() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Source", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "Sibling", PageType::Rich, "", "", None, 1).await;

  let source_id = pid(1);
  let observed = worker
    .submit(move |conn| {
      conn.execute_batch(
        "CREATE TABLE fk_parent (id TEXT PRIMARY KEY);
         CREATE TABLE fk_child (
           id TEXT PRIMARY KEY,
           parent_id TEXT REFERENCES fk_parent(id) DEFERRABLE INITIALLY DEFERRED
         );
         CREATE TRIGGER duplicate_commit_failure AFTER INSERT ON search_index
         BEGIN INSERT INTO fk_child VALUES ('forced', 'missing'); END;",
      )?;
      let duplicate = repo::duplicate_page_core(conn, &source_id, None);
      let is_autocommit = conn.is_autocommit();
      conn.execute_batch("DROP TRIGGER duplicate_commit_failure;")?;
      Ok((duplicate.is_err(), is_autocommit))
    })
    .await
    .expect("worker submit");
  assert!(observed.0, "the deferred FK must fail the COMMIT");
  assert!(
    observed.1,
    "connection must not be left inside a transaction after a failed COMMIT"
  );

  // No partial rows: no copy, no shifted sibling position, no search row.
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, 2);
  assert_eq!(
    count_sql(
      &worker,
      "SELECT COUNT(*) FROM search_index WHERE title LIKE '% - Copy'"
    )
    .await,
    0
  );
  let sibling_position = worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT position FROM pages WHERE id = ?1",
        params![pid(2)],
        |row| row.get::<_, i64>(0),
      )?)
    })
    .await
    .expect("sibling position");
  assert_eq!(
    sibling_position, 1,
    "the position shift must be rolled back"
  );

  // The connection is still usable for the next job.
  let fetched_id = pid(1);
  let fetched = submit_page(&worker, move |conn| repo::get_page_core(conn, &fetched_id))
    .await
    .expect("get after rollback");
  assert!(fetched.is_some());

  shutdown(worker).await;
}

// (11) Hierarchy move rules: reorder, descendant rejection, 404s, clamp.
