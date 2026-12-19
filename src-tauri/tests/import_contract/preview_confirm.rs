use super::*;

#[tokio::test]
async fn failed_provenance_write_rolls_back_and_leaves_no_open_transaction() {
  let fx = make_fixture();
  // A trigger that aborts every provenance write forces the LAST step of the
  // one transaction to fail deterministically (Bun's ingest-transaction test
  // does the same) without touching production code.
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "CREATE TRIGGER fail_provenance BEFORE INSERT ON import_sources
                 BEGIN SELECT RAISE(ABORT, 'forced provenance failure'); END",
      )?;
      Ok(())
    })
    .await
    .expect("create trigger");
  let before = counts(&fx.worker).await;
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part(
      "file",
      "tx.txt",
      "text/plain",
      b"transaction body",
    )],
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::INTERNAL_SERVER_ERROR,
    "{:?}",
    res.json()
  );
  assert_eq!(
    res.json(),
    json!({"error": "The import could not be completed.", "code": "internal"})
  );
  assert_eq!(
    counts(&fx.worker).await,
    before,
    "the whole import rolled back"
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM import_sources").await,
    0
  );
  assert_eq!(
    scalar(&fx.worker, "SELECT count(*) FROM pages WHERE title = 'tx'").await,
    0
  );

  // The rollback released the write lock: a later import must succeed. If the
  // failed one had left the connection in a transaction, BEGIN IMMEDIATE
  // would fail instead.
  fx.worker
    .submit(|conn| {
      conn.execute_batch("DROP TRIGGER fail_provenance")?;
      Ok(())
    })
    .await
    .expect("drop trigger");
  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "after.txt", "text/plain", b"after")],
  )
  .await;
  assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
}

// ---------------------------------------------------------------------------
// Preview/confirm: writes, parent semantics, consumption and revalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn preview_confirm_commit_and_parent_semantics() {
  let fx = make_fixture();
  let parent = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Parent", "content": "[]"}),
  )
  .await;
  assert_eq!(parent.status, StatusCode::CREATED);
  let parent_id = parent.json()["page"]["id"]
    .as_str()
    .expect("id")
    .to_string();

  let before = counts(&fx.worker).await;
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "a.md", "text/markdown", b"# A"),
      file_part("file", "b.md", "text/markdown", b"# B"),
      text_part("parentId", parent_id.clone()),
    ],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  assert_eq!(
    counts(&fx.worker).await,
    before,
    "preview must write nothing"
  );

  let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(
    confirmed.status,
    StatusCode::CREATED,
    "{:?}",
    confirmed.json()
  );
  let body = confirmed.json();
  let pages = body["pages"].as_array().expect("pages");
  assert_eq!(pages.len(), 2);
  for page in pages {
    assert_eq!(page["parentId"], json!(parent_id));
  }
  let after = counts(&fx.worker).await;
  assert_eq!(after.pages, before.pages + 2);
  assert_eq!(after.attachments, before.attachments + 2);
  assert_eq!(after.import_sources, before.import_sources + 2);
  assert_eq!(after.search_index, before.search_index + 2);

  // An explicit parentId at confirm overrides the preview's value; `null`
  // means root.
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part(
      "file",
      "override.md",
      "text/markdown",
      b"# Override",
    )],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let confirmed = confirm(
    &fx.router,
    &preview_id,
    json!({"parentId": parent_id.clone()}),
  )
  .await;
  assert_eq!(
    confirmed.status,
    StatusCode::CREATED,
    "{:?}",
    confirmed.json()
  );
  assert_eq!(confirmed.json()["pages"][0]["parentId"], json!(parent_id));

  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "root.md", "text/markdown", b"# Root")],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let confirmed = confirm(&fx.router, &preview_id, json!({"parentId": null})).await;
  assert_eq!(
    confirmed.status,
    StatusCode::CREATED,
    "{:?}",
    confirmed.json()
  );
  assert_eq!(confirmed.json()["pages"][0]["parentId"], Value::Null);
}

#[tokio::test]
async fn preview_confirm_rolls_back_when_parent_disappears() {
  let fx = make_fixture();
  let parent = post_json(
    &fx.router,
    "/api/pages",
    json!({"title": "Doomed parent", "content": "[]"}),
  )
  .await;
  let parent_id = parent.json()["page"]["id"]
    .as_str()
    .expect("id")
    .to_string();
  let before = counts(&fx.worker).await;

  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[
      file_part("file", "r1.md", "text/markdown", b"# R1"),
      file_part("file", "r2.md", "text/markdown", b"# R2"),
      text_part("parentId", parent_id.clone()),
    ],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  assert_eq!(counts(&fx.worker).await, before);

  // The parent is trashed after preview; the create validates it inside the
  // confirm transaction, so the whole batch (including the first item, which
  // was already written) must roll back.
  fx.worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET deleted_at = '2026-12-16T00:00:00.000Z' WHERE id = ?",
        rusqlite::params![parent_id],
      )?;
      Ok(())
    })
    .await
    .expect("trash parent");

  let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(
    confirmed.status,
    StatusCode::NOT_FOUND,
    "{:?}",
    confirmed.json()
  );
  assert_eq!(confirmed.json()["code"], json!("parent_not_found"));
  assert_eq!(counts(&fx.worker).await, before);
}

#[tokio::test]
async fn confirm_consumes_the_preview_and_refuses_bad_overrides() {
  let fx = make_fixture();

  // Unknown id.
  let before = counts(&fx.worker).await;
  let unknown = confirm(&fx.router, MISSING_UUID, json!({})).await;
  assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
  assert_eq!(unknown.json()["code"], json!("invalid_field"));
  assert_eq!(counts(&fx.worker).await, before);

  // A rename that violates the page-title schema writes nothing.
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "x.md", "text/markdown", b"# x")],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let bad = confirm(&fx.router, &preview_id, json!({"items": [{"title": ""}]})).await;
  assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.json());
  assert_eq!(bad.json()["code"], json!("invalid_field"));
  assert_eq!(counts(&fx.worker).await, before);

  // The preview was consumed by the failed confirm (Bun takes it first), so
  // the same id is now expired. Preview again for the echo check.
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "echo.md", "text/markdown", b"# Echo")],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let echoed = confirm(
    &fx.router,
    &preview_id,
    json!({"items": [{"intent": "attach"}]}),
  )
  .await;
  assert_eq!(
    echoed.status,
    StatusCode::BAD_REQUEST,
    "{:?}",
    echoed.json()
  );
  assert_eq!(
    echoed.json()["error"],
    json!("The import intent changed. Preview the file again.")
  );
  assert_eq!(counts(&fx.worker).await, before);

  // Discard releases a preview; a later confirm writes nothing.
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part(
      "file",
      "discard.md",
      "text/markdown",
      b"# Discard",
    )],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let discarded = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
  assert_eq!(discarded.status, StatusCode::OK);
  assert_eq!(discarded.json(), json!({"ok": true}));
  let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(confirmed.status, StatusCode::BAD_REQUEST);
  assert_eq!(confirmed.json()["code"], json!("invalid_field"));
  assert_eq!(counts(&fx.worker).await, before);

  // Idempotent discard of an unknown id.
  let again = delete(&fx.router, &format!("/api/import/preview/{MISSING_UUID}")).await;
  assert_eq!(again.status, StatusCode::OK);
  assert_eq!(again.json(), json!({"ok": true}));

  // Reuse: a successful confirm cannot be replayed.
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "once.md", "text/markdown", b"# Once")],
  )
  .await;
  let preview_id = preview_id_of(&preview).await;
  let first = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.json());
  let after_first = counts(&fx.worker).await;
  let second = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(second.status, StatusCode::BAD_REQUEST);
  assert_eq!(counts(&fx.worker).await, after_first);
}

#[tokio::test]
async fn confirm_rejects_an_injected_bad_descriptor() {
  let fx = make_fixture();
  // A descriptor that cannot be produced through /preview (its field schema
  // rejects the title) but could only arrive through a drifted store: the
  // confirm-time revalidation must refuse it before any write.
  let deps = IngestDependencies::new(fx.state.parser_pool.clone());
  let prepared = prepare_import(
    &IngestFileInput {
      source_kind: "file".to_string(),
      bytes: b"# Bad\n\nbody".to_vec().into(),
      reported_type: Some("text/markdown".to_string()),
      original_name: "bad.md".to_string(),
      title: None,
      parent_id: None,
      create_page: true,
      intent: None,
      target_type: None,
      icon: None,
      color: None,
      content: None,
      attach_to_page: None,
      apply_routing_defaults: true,
    },
    &deps,
  )
  .await
  .expect("prepared");
  let mut prepared = prepared;
  prepared.page.as_mut().expect("page").title = String::new();
  let preview_id = fx
    .state
    .preview_store
    .store(vec![prepared])
    .expect("stored");

  let before = counts(&fx.worker).await;
  let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
  assert_eq!(
    confirmed.status,
    StatusCode::BAD_REQUEST,
    "{:?}",
    confirmed.json()
  );
  assert_eq!(confirmed.json()["code"], json!("invalid_field"));
  assert_eq!(counts(&fx.worker).await, before);
}

/// One freshly generated id per extracted image: the removed index map
/// assigned exactly one id per image, and the loop keeps that count while
/// generating a fresh id on every prepare call.
#[tokio::test]
async fn prepare_generates_one_fresh_id_per_extracted_image() {
  let fx = make_fixture();
  let deps = IngestDependencies::new(fx.state.parser_pool.clone());
  let input = || IngestFileInput {
    source_kind: "file".to_string(),
    bytes: corpus("sample.docx").into(),
    reported_type: Some(
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string(),
    ),
    original_name: "notes.docx".to_string(),
    title: None,
    parent_id: None,
    create_page: true,
    intent: Some(rtwiki_lib::features::import::models::ImportIntent::Convert),
    target_type: None,
    icon: None,
    color: None,
    content: None,
    attach_to_page: None,
    apply_routing_defaults: true,
  };
  let first = prepare_import(&input(), &deps).await.expect("prepared");
  let second = prepare_import(&input(), &deps)
    .await
    .expect("prepared again");
  assert_eq!(first.images.len(), 1, "one id per extracted image");
  assert_eq!(second.images.len(), 1);
  for image in first.images.iter().chain(second.images.iter()) {
    assert_eq!(image.id.len(), 36, "a generated UUID: {}", image.id);
    assert_eq!(image.id.chars().filter(|c| *c == '-').count(), 4);
  }
  assert_ne!(first.images[0].id, second.images[0].id, "fresh per call");
}
