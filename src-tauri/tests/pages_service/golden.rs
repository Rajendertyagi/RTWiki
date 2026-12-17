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

  fn normalize_page(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      for key in ["createdAt", "updatedAt"] {
        if obj.contains_key(key) {
          obj.insert(key.to_string(), json!("<timestamp>"));
        }
      }
    }
  }
  fn normalize_revision(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      obj.insert("id".to_string(), json!("<revision-id>"));
      for key in ["capturedAt", "createdAt"] {
        if obj.contains_key(key) {
          obj.insert(key.to_string(), json!("<timestamp>"));
        }
      }
    }
  }
  fn normalize_operation(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      obj.insert("id".to_string(), json!("<operation-id>"));
      if obj.contains_key("createdAt") {
        obj.insert("createdAt".to_string(), json!("<timestamp>"));
      }
      for key in ["beforeRevisionId", "afterRevisionId"] {
        if obj.get(key).is_some_and(|v| !v.is_null()) {
          obj.insert(key.to_string(), json!("<revision-id>"));
        }
      }
    }
  }

  let mut rust_value = json!({
    "getPage": {
      "target": serde_json::to_value(&target_page).expect("target serializes"),
      "linker": serde_json::to_value(&linker_page).expect("linker serializes"),
      "template": serde_json::to_value(&template_page).expect("template serializes"),
      "identity": serde_json::to_value(&identity_page).expect("identity serializes"),
    },
    "listPages": json!({
      "pages": serde_json::to_value(&list.pages).expect("pages serialize"),
      "total": list.total,
    }),
    "listRevisions": {
      "linker": serde_json::to_value(&revisions).expect("revisions serialize"),
    },
    "listRecoveryOperations": serde_json::to_value(&operations).expect("operations serialize"),
  });
  for page in rust_value["getPage"]
    .as_object_mut()
    .expect("getPage object")
    .values_mut()
  {
    normalize_page(page);
  }
  if let Some(pages) = rust_value["listPages"]["pages"].as_array_mut() {
    for page in pages.iter_mut() {
      normalize_page(page);
    }
    pages.sort_by(|a, b| {
      a["id"]
        .as_str()
        .unwrap_or_default()
        .cmp(b["id"].as_str().unwrap_or_default())
    });
  }
  for revision in rust_value["listRevisions"]["linker"]
    .as_array_mut()
    .expect("revisions array")
  {
    normalize_revision(revision);
  }
  for operation in rust_value["listRecoveryOperations"]
    .as_array_mut()
    .expect("operations array")
  {
    normalize_operation(operation);
  }

  let mut fixture: Value =
    serde_json::from_str(include_str!("../fixtures/bun_page_responses.json"))
      .expect("golden fixture parses as JSON");
  fixture
    .as_object_mut()
    .expect("fixture object")
    .remove("_generated");

  if rust_value != fixture {
    panic!(
      "Rust page responses differ from the Bun golden fixture \
       (genuine difference — do not normalize it away)\n\
       --- Rust ---\n{}\n--- Bun fixture ---\n{}",
      serde_json::to_string_pretty(&rust_value).expect("rust pretty"),
      serde_json::to_string_pretty(&fixture).expect("fixture pretty")
    );
  }

  shutdown(worker).await;
}
