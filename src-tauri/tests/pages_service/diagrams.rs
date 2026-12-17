use super::*;

#[test]
fn diagram_extraction_pure_cases() {
  // Top-level bare-string block with id + language.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"paragraph","content":[{"type":"text","text":"intro","styles":{}}]},
      {"type":"diagram","id":"d1","props":{"language":"plantuml"},"content":"@startuml\nA --> B\n@enduml"}
    ])
    .to_string(),
  )
  .expect("extract");
  assert_eq!(result.len(), 1);
  assert_eq!(result[0].index, 0);
  assert_eq!(result[0].block_id.as_deref(), Some("d1"));
  assert_eq!(result[0].language, VisualPageDiagramLanguage::Plantuml);
  assert_eq!(result[0].source, "@startuml\nA --> B\n@enduml");
  assert!(!result[0].truncated);

  // PlainContent[] joins with no separator, link nodes included.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([{
      "type":"diagram",
      "content":[
        {"type":"text","text":"graph TD\n  A","styles":{}},
        {"type":"text","text":" --> B","styles":{}},
        {"type":"link","href":"https://example.invalid","content":[{"type":"text","text":"!"}]}
      ]
    }])
    .to_string(),
  )
  .expect("extract join");
  assert_eq!(result[0].source, "graph TD\n  A --> B!");

  // Nested children + mindMap alias, addressed by index.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([{
      "type":"bulletListItem","content":[],
      "children":[
        {"type":"diagram","content":"first"},
        {"type":"mindMap","id":"m1","content":"second"}
      ]
    }])
    .to_string(),
  )
  .expect("extract nested");
  assert_eq!(result.len(), 2);
  assert_eq!(result[0].source, "first");
  assert_eq!(result[0].block_id, None);
  assert_eq!(result[1].index, 1);
  assert_eq!(result[1].block_id.as_deref(), Some("m1"));
  assert_eq!(result[1].source, "second");

  // Duplicate and missing ids are addressed by index only.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"diagram","id":"dup","content":"one"},
      {"type":"diagram","id":"dup","content":"two"},
      {"type":"diagram","content":"three"}
    ])
    .to_string(),
  )
  .expect("extract dup ids");
  let addressed: Vec<(usize, Option<&str>, &str)> = result
    .iter()
    .map(|d| (d.index, d.block_id.as_deref(), d.source.as_str()))
    .collect();
  assert_eq!(
    addressed,
    [
      (0, Some("dup"), "one"),
      (1, Some("dup"), "two"),
      (2, None, "three")
    ]
  );

  // Language normalization: bogus and non-string default to mermaid.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"diagram","content":"a"},
      {"type":"diagram","props":{"language":"graphviz"},"content":"b"},
      {"type":"diagram","props":{"language":"bogus"},"content":"c"},
      {"type":"diagram","props":{"language":42},"content":"d"}
    ])
    .to_string(),
  )
  .expect("extract languages");
  let languages: Vec<VisualPageDiagramLanguage> = result.iter().map(|d| d.language).collect();
  assert_eq!(
    languages,
    [
      VisualPageDiagramLanguage::Mermaid,
      VisualPageDiagramLanguage::Graphviz,
      VisualPageDiagramLanguage::Mermaid,
      VisualPageDiagramLanguage::Mermaid
    ]
  );

  // Depth cap 64: at-cap found, beyond-cap omitted.
  fn nested_diagram(depth: usize, source: &str) -> Value {
    let mut block = json!({"type":"diagram","content":source});
    for _ in 1..depth {
      block = json!({"type":"paragraph","content":[],"children":[block]});
    }
    block
  }
  let at_cap = extract_diagrams(
    &PageType::Rich,
    &json!([nested_diagram(64, "deep")]).to_string(),
  )
  .expect("at cap");
  assert_eq!(at_cap.len(), 1);
  let beyond = extract_diagrams(
    &PageType::Rich,
    &json!([nested_diagram(65, "deep")]).to_string(),
  )
  .expect("beyond cap");
  assert!(beyond.is_empty());

  // 50-entry cap.
  let blocks: Vec<Value> = (0..55)
    .map(|i| json!({"type":"diagram","content":format!("source {i}")}))
    .collect();
  let result = extract_diagrams(&PageType::Rich, &json!(blocks).to_string()).expect("cap 50");
  assert_eq!(result.len(), 50);
  assert_eq!(result[49].source, "source 49");

  // Truncation at 100,000 UTF-16 units, flagged.
  let over = extract_diagrams(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"x".repeat(100_001)}]).to_string(),
  )
  .expect("truncated");
  assert!(over[0].truncated);
  assert_eq!(over[0].source.chars().count(), 100_000);
  let exact = extract_diagrams(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"x".repeat(100_000)}]).to_string(),
  )
  .expect("exact");
  assert!(!exact[0].truncated);

  // Empty rich content reads as no diagrams; malformed refuses.
  assert!(extract_diagrams(&PageType::Rich, "")
    .expect("empty")
    .is_empty());
  assert!(extract_diagrams(&PageType::Rich, "[]")
    .expect("empty array")
    .is_empty());
  assert!(matches!(
    extract_diagrams(&PageType::Rich, "not json"),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    extract_diagrams(&PageType::Rich, "{\"blocks\":[]}"),
    Err(PageError::DiagramMalformed(_))
  ));

  // A diagram-typed inline inside a table cell is NOT walked (cells
  // hold inline content, not blocks) — Bun parity.
  let table_doc = json!([{
    "type":"table",
    "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"diagram","content":"cell source"}]}]}]},
    "children":[]
  }])
  .to_string();
  assert!(
    extract_diagrams(&PageType::Rich, &table_doc)
      .expect("table")
      .is_empty(),
    "table-cell diagrams must not be extracted"
  );

  // Diagram pages: v1 reads as one synthetic main entry; v2 per block.
  let v1 = extract_diagrams(
    &PageType::Diagram,
    &json!({"version":1,"type":"diagram","source":"graph TD\n A --> B"}).to_string(),
  )
  .expect("v1");
  assert_eq!(v1.len(), 1);
  assert_eq!(v1[0].block_id.as_deref(), Some("main"));
  assert_eq!(v1[0].source, "graph TD\n A --> B");
  let v2 = extract_diagrams(
    &PageType::Diagram,
    &json!({"version":2,"type":"diagram","blocks":[{"id":"a","source":"first"},{"id":"b","source":"second","language":"plantuml"}]})
      .to_string(),
  )
  .expect("v2");
  assert_eq!(v2.len(), 2);
  assert_eq!(v2[1].language, VisualPageDiagramLanguage::Plantuml);
  assert!(matches!(
    extract_diagrams(&PageType::Diagram, "garbage"),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    extract_diagrams(&PageType::Diagram, ""),
    Err(PageError::DiagramMalformed(_))
  ));

  // Other page types carry no diagrams.
  for ty in [
    PageType::Markdown,
    PageType::Html,
    PageType::Code,
    PageType::File,
    PageType::Render,
  ] {
    assert!(extract_diagrams(&ty, "anything")
      .expect("other types")
      .is_empty());
  }
}

#[test]
fn diagram_index_parsing() {
  assert_eq!(parse_diagram_index("0"), Some(0));
  assert_eq!(parse_diagram_index("1"), Some(1));
  assert_eq!(parse_diagram_index("49"), Some(49));
  for raw in [
    "0x10", "1e1", "  ", "-1", "1.5", "abc", "", " 1", "1 ", "+1",
  ] {
    assert_eq!(parse_diagram_index(raw), None, "must refuse {raw:?}");
  }
  assert_eq!(
    parse_diagram_index("99999999999999999999"),
    Some(rtwiki_lib::features::pages::diagrams::MAX_SAFE_INTEGER)
  );
}

// (16) Targeted diagram edit (pure surgery + service composition).
#[tokio::test]
async fn diagram_edit_service_composition() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = json!([
    {"type":"diagram","id":"d1","props":{"language":"plantuml","backgroundColor":"red"},"content":"@startuml\nA --> B"},
    {"type":"bulletListItem","content":[],"children":[{"type":"diagram","content":[{"type":"text","text":"graph TD\n  X","styles":{}},{"type":"text","text":" --> Y","styles":{}}]}]}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("DiagSvc", PageType::Rich, &content))
    .await
    .expect("create");

  let updated = service::edit_diagram_source(
    &worker,
    &page.id,
    1,
    "graph LR\n  P --> Q",
    Some(VisualPageDiagramLanguage::Graphviz),
    page.version,
  )
  .await
  .expect("edit");
  assert_eq!(updated.version, page.version + 1);
  let blocks: Value = serde_json::from_str(&updated.content).expect("parse");
  // Untouched block keeps its form and props exactly.
  assert_eq!(blocks[0]["content"], json!("@startuml\nA --> B"));
  assert_eq!(
    blocks[0]["props"],
    json!({"language":"plantuml","backgroundColor":"red"})
  );
  // Edited block: single text node + new language.
  assert_eq!(
    blocks[1]["children"][0]["content"],
    json!([{"type":"text","text":"graph LR\n  P --> Q","styles":{}}])
  );
  assert_eq!(
    blocks[1]["children"][0]["props"],
    json!({"language":"graphviz"})
  );

  // The pre-edit snapshot is the newest revision.
  let revs = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].content, content);

  // Unknown page: not-found before the index is examined.
  let err = service::edit_diagram_source(&worker, &pid(999), 0, "x", None, 1)
    .await
    .expect_err("missing page");
  assert!(matches!(err, PageError::NotFound(_)), "got {err:?}");

  // Out-of-range index on a real page: DiagramNotFound.
  let err = service::edit_diagram_source(&worker, &page.id, 99, "x", None, updated.version)
    .await
    .expect_err("out of range");
  assert!(matches!(err, PageError::DiagramNotFound), "got {err:?}");

  // The 50-entry cap binds the edit path too: index 49 editable, 50 not.
  let many: Vec<Value> = (0..51)
    .map(|i| json!({"type":"diagram","content":format!("source {i}")}))
    .collect();
  let many_page = service::create_page(
    &worker,
    &create_input("Many", PageType::Rich, &json!(many).to_string()),
  )
  .await
  .expect("create many");
  let edited = service::edit_diagram_source(
    &worker,
    &many_page.id,
    49,
    "source 49 updated",
    None,
    many_page.version,
  )
  .await
  .expect("edit 49");
  let blocks: Value = serde_json::from_str(&edited.content).expect("parse");
  assert_eq!(blocks[49]["content"], json!("source 49 updated"));
  assert_eq!(
    blocks[50]["content"],
    json!("source 50"),
    "the 51st block is untouched"
  );
  let err = service::edit_diagram_source(&worker, &many_page.id, 50, "nope", None, edited.version)
    .await
    .expect_err("index 50 must not resolve");
  assert!(matches!(err, PageError::DiagramNotFound), "got {err:?}");

  // Source cap counts code points, matching the route/Zod cap:
  // 100000 astral characters (200000 UTF-16 units) pass, 100001 refuse.
  let astral_at_cap = "\u{1F600}".repeat(100_000);
  let edited =
    service::edit_diagram_source(&worker, &page.id, 0, &astral_at_cap, None, updated.version)
      .await
      .expect("100000 astral code points must pass the service cap");
  let astral_over_cap = "\u{1F600}".repeat(100_001);
  let err =
    service::edit_diagram_source(&worker, &page.id, 0, &astral_over_cap, None, edited.version)
      .await
      .expect_err("100001 code points must refuse");
  assert!(matches!(err, PageError::Validation(_)), "got {err:?}");

  shutdown(worker).await;
}

// (17) Per-type create/update validation (starter documents, strict
// update, exact Bun messages for the probed cases).
