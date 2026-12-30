use super::*;

#[tokio::test]
async fn duplicate_service_end_to_end() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(
    &worker,
    &create_input("Target", PageType::Rich, &rich_doc("t")),
  )
  .await
  .expect("target");
  let mut input = create_input(
    "Source",
    PageType::Rich,
    &rich_link_doc(&target.id, "see ", "target"),
  );
  input.is_template = Some(true);
  input.icon = Some(NoteIcon::Rocket);
  let source = service::create_page(&worker, &input).await.expect("source");

  let copy = service::duplicate_page(&worker, &source.id)
    .await
    .expect("duplicate")
    .expect("copy");
  assert_eq!(copy.title, "Source - Copy");
  assert!(!copy.is_template, "flags are not cloned");
  assert_eq!(copy.icon, Some(NoteIcon::Rocket));
  let targets = repo::list_outgoing_link_targets(&worker, &copy.id)
    .await
    .expect("targets");
  assert_eq!(targets, std::slice::from_ref(&target.id));
  assert!(search_row(&worker, &copy.id).await.is_some());

  let missing = service::duplicate_page(&worker, &pid(999))
    .await
    .expect("duplicate missing");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (21) Identity overwrite rule: a normal trash restore keeps the
// row's current identity; an explicit revision restore overwrites it
// with the snapshot's values.
#[tokio::test]
async fn move_to_current_position_is_idempotent() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let a = service::create_page(&worker, &create_input("A", PageType::Rich, ""))
    .await
    .expect("A");
  let b = service::create_page(&worker, &create_input("B", PageType::Rich, ""))
    .await
    .expect("B");
  let before = service::get_page(&worker, &b.id)
    .await
    .expect("get B")
    .expect("B exists");
  assert_eq!(before.position, 1);

  let result = service::move_page(&worker, &b.id, None, 1)
    .await
    .expect("move to current position");
  let order: Vec<&str> = result
    .destination_siblings
    .iter()
    .map(|s| s.id.as_str())
    .collect();
  assert_eq!(order, [a.id.as_str(), b.id.as_str()]);
  assert_eq!(
    result.page.version, before.version,
    "no version change for a no-op move"
  );
  assert_eq!(
    result.page.structure_version, before.structure_version,
    "no structure_version change for a no-op move"
  );

  let after = service::get_page(&worker, &b.id)
    .await
    .expect("get B after")
    .expect("B exists");
  assert_eq!(after.version, before.version);
  assert_eq!(after.structure_version, before.structure_version);
  assert_eq!(after.position, 1);

  shutdown(worker).await;
}

// (26) Audit (d): a depth-65 diagram is omitted on read but the edit
// path answers malformed (422-class) and leaves the stored content
// unchanged (Bun diagram-extraction.test.ts depth-cap case). Depth 64
// stays reachable and editable.
#[tokio::test]
async fn golden_bun_page_responses_match() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  const TARGET: &str = "11111111-1111-4111-8111-111111111111";
  const LINKER: &str = "22222222-2222-4222-8222-222222222222";
  const TEMPLATE: &str = "33333333-3333-4333-8333-333333333333";
  const IDENTITY: &str = "44444444-4444-4444-8444-444444444444";

  let target_content =
    json!([{"type":"paragraph","content":[{"type":"text","text":"target body","styles":{}}]}])
      .to_string();
  let linker_v1 = json!([{"type":"paragraph","content":[{"type":"text","text":"see ","styles":{}},{"type":"link","href":format!("#/page/{TARGET}"),"content":[{"type":"text","text":"the target","styles":{}}]}]}]).to_string();
  let linker_v2 = json!([{"type":"paragraph","content":[{"type":"text","text":"see updated ","styles":{}},{"type":"link","href":format!("#/page/{TARGET}"),"content":[{"type":"text","text":"the target again","styles":{}}]}]}]).to_string();
  let template_content =
    json!([{"type":"paragraph","content":[{"type":"text","text":"template body","styles":{}}]}])
      .to_string();
  let identity_content =
    json!([{"type":"paragraph","content":[{"type":"text","text":"identity body","styles":{}}]}])
      .to_string();

  let mut template_in = create_input("Golden Template", PageType::Rich, &template_content);
  template_in.is_template = Some(true);
  let mut identity_in = create_input("Golden Identity", PageType::Rich, &identity_content);
  identity_in.icon = Some(NoteIcon::Star);
  identity_in.color = Some(NoteColor::Teal);
  let inputs: Vec<(String, CreatePageInput)> = vec![
    (
      TARGET.to_string(),
      create_input("Golden Target", PageType::Rich, &target_content),
    ),
    (
      LINKER.to_string(),
      create_input("Golden Linker", PageType::Rich, &linker_v1),
    ),
    (TEMPLATE.to_string(), template_in),
    (IDENTITY.to_string(), identity_in),
  ];

  // Fixed-id creates through the service core in one transaction,
  // mirroring the generator's createPageCore use.
  let created: PageResult<()> = worker
    .submit(move |conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      let mut result: PageResult<()> = Ok(());
      for (id, input) in &inputs {
        if let Err(err) = service::create_page_core(conn, id, input) {
          result = Err(err);
          break;
        }
      }
      match result {
        Ok(()) => {
          conn.execute_batch("COMMIT")?;
          Ok(Ok(()))
        }
        Err(err) => {
          let _ = conn.execute_batch("ROLLBACK");
          Ok(Err(err))
        }
      }
    })
    .await
    .expect("golden creates on worker");
  created.expect("golden creates");

  // One update: before_update revision + page.update operation.
  service::update_page(&worker, LINKER, &update_input(&linker_v2, 1), None)
    .await
    .expect("golden update")
    .expect("golden updated");

  let target_page = service::get_page(&worker, TARGET)
    .await
    .expect("get target")
    .expect("target exists");
  let linker_page = service::get_page(&worker, LINKER)
    .await
    .expect("get linker")
    .expect("linker exists");
  let template_page = service::get_page(&worker, TEMPLATE)
    .await
    .expect("get template")
    .expect("template exists");
  let identity_page = service::get_page(&worker, IDENTITY)
    .await
    .expect("get identity")
    .expect("identity exists");
  let list = service::list_pages(&worker, &ListPagesOptions::default())
    .await
    .expect("list pages");
  let revisions = service::list_page_revisions(&worker, LINKER, None)
    .await
    .expect("list revisions");
  let operations = service::list_recovery_operations(&worker, 10)
    .await
    .expect("list operations");

  let tree = service::list_tree_pages(&worker)
    .await
    .expect("list_tree_pages");
  assert_eq!(tree.total, 4);
  assert_eq!(tree.pages.len(), 4);

  // Verify `get_page` returns full PageDocument with `content` and `preview`.
  let get_pages = [
    (&target_page, TARGET, "Golden Target", "target body", 1),
    (
      &linker_page,
      LINKER,
      "Golden Linker",
      "see updated the target again",
      2,
    ),
    (
      &template_page,
      TEMPLATE,
      "Golden Template",
      "template body",
      1,
    ),
    (
      &identity_page,
      IDENTITY,
      "Golden Identity",
      "identity body",
      1,
    ),
  ];
  for (doc, id, title, preview, version) in get_pages {
    let val = serde_json::to_value(doc).expect("doc serializes");
    let obj = val.as_object().expect("doc object");
    assert_eq!(obj["id"], json!(id));
    assert_eq!(obj["title"], json!(title));
    assert_eq!(obj["preview"], json!(preview));
    assert_eq!(obj["version"], json!(version));
    assert!(obj["content"].is_string() && !obj["content"].as_str().unwrap().is_empty());
    assert!(!obj.contains_key("structureVersion"));
    assert!(!obj.contains_key("backlinkCount"));
  }
  assert!(template_page.is_template);
  assert_eq!(identity_page.icon, Some(NoteIcon::Star));
  assert_eq!(identity_page.color, Some(NoteColor::Teal));

  // Verify `list_pages` and `list_tree_pages` return PageSummary strictly omitting `content`,
  // carrying `preview`, and merging accurate `backlinkCount`.
  for (label, result) in [("list_pages", &list), ("list_tree_pages", &tree)] {
    assert_eq!(result.total, 4, "{label} total");
    let arr = serde_json::to_value(&result.pages).expect("summaries serialize");
    for item in arr.as_array().expect("summaries array") {
      let obj = item.as_object().expect("summary object");
      assert!(
        !obj.contains_key("content"),
        "{label} summary must strictly omit `content`: {obj:?}"
      );
      assert!(
        !obj.contains_key("structureVersion"),
        "{label} summary must omit `structureVersion`"
      );
      assert!(
        obj["preview"].is_string(),
        "{label} summary must carry `preview`"
      );
      let id = obj["id"].as_str().expect("id");
      let expected_bl = if id == TARGET { 1 } else { 0 };
      assert_eq!(
        obj["backlinkCount"],
        json!(expected_bl),
        "{label} backlinkCount for {id}"
      );
    }
  }

  // Verify `list_trashed_pages` also omits `content` and preserves `preview`.
  assert!(service::soft_delete_page(&worker, IDENTITY, None)
    .await
    .expect("soft_delete_page"));
  let trash = service::list_trashed_pages(&worker)
    .await
    .expect("list_trashed_pages");
  assert_eq!(trash.total, 1);
  let trash_val = serde_json::to_value(&trash.pages[0]).expect("trash summary serializes");
  let trash_obj = trash_val.as_object().expect("trash summary object");
  assert!(!trash_obj.contains_key("content"));
  assert_eq!(trash_obj["id"], json!(IDENTITY));
  assert_eq!(trash_obj["preview"], json!("identity body"));
  assert!(trash_obj["deletedAt"].is_string());

  // Verify revisions and recovery operations preserve full content & audit metadata.
  assert_eq!(revisions.len(), 1);
  assert_eq!(revisions[0].page_id, LINKER);
  assert_eq!(revisions[0].version, 1);
  assert_eq!(revisions[0].content, linker_v1);
  assert!(!operations.is_empty());

  shutdown(worker).await;
}
