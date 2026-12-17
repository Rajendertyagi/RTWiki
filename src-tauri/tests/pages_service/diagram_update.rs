use super::*;

#[test]
fn diagram_update_pure_cases() {
  // Bare-string content stays a string.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"old source"}]).to_string(),
    0,
    "new source",
    None,
  )
  .expect("update");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["content"], json!("new source"));

  // PlainContent[] becomes a single text node.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":[{"type":"text","text":"graph TD\n  A","styles":{}},{"type":"text","text":" --> B","styles":{}}]}])
      .to_string(),
    0,
    "graph LR\n  X --> Y",
    None,
  )
  .expect("update array");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(
    blocks[0]["content"],
    json!([{"type":"text","text":"graph LR\n  X --> Y","styles":{}}])
  );

  // Traversal index across nested diagrams; the rest is intact.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([
      {"type":"diagram","content":"first"},
      {"type":"bulletListItem","content":[],"children":[{"type":"diagram","content":"second"},{"type":"mindMap","content":"third"}]}
    ])
    .to_string(),
    2,
    "third updated",
    None,
  )
  .expect("update nested");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["content"], json!("first"));
  assert_eq!(blocks[1]["children"][0]["content"], json!("second"));
  assert_eq!(blocks[1]["children"][1]["content"], json!("third updated"));

  // Language set only when provided; other props preserved.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","props":{"language":"mermaid","backgroundColor":"red"},"content":"a"}]).to_string(),
    0,
    "b",
    Some(VisualPageDiagramLanguage::Plantuml),
  )
  .expect("update language");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(
    blocks[0]["props"],
    json!({"language":"plantuml","backgroundColor":"red"})
  );

  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","props":{"language":"graphviz"},"content":"a"}]).to_string(),
    0,
    "b",
    None,
  )
  .expect("update keep language");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["props"], json!({"language":"graphviz"}));

  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"a"}]).to_string(),
    0,
    "b",
    Some(VisualPageDiagramLanguage::Graphviz),
  )
  .expect("update create props");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["props"], json!({"language":"graphviz"}));

  // Not-found vs malformed are distinct.
  let stored = json!([{"type":"diagram","content":"a"}]).to_string();
  assert!(matches!(
    update_diagram_source(&PageType::Rich, &stored, 1, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Rich, "", 0, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Markdown, "anything", 0, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Rich, "not json", 0, "b", None),
    Err(PageError::DiagramMalformed(_))
  ));

  // Diagram pages: v2 entry update + v1 rewritten as v2.
  let updated = update_diagram_source(
    &PageType::Diagram,
    &json!({"version":2,"type":"diagram","blocks":[{"id":"a","source":"first"},{"id":"b","source":"second","language":"graphviz"}]})
      .to_string(),
    1,
    "second updated",
    Some(VisualPageDiagramLanguage::Plantuml),
  )
  .expect("update v2");
  let parsed: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(parsed["version"], json!(2));
  assert_eq!(parsed["blocks"][0]["source"], json!("first"));
  assert_eq!(parsed["blocks"][1]["source"], json!("second updated"));
  assert_eq!(parsed["blocks"][1]["language"], json!("plantuml"));

  let updated = update_diagram_source(
    &PageType::Diagram,
    &json!({"version":1,"type":"diagram","source":"graph TD\n A --> B"}).to_string(),
    0,
    "graph LR\n X --> Y",
    None,
  )
  .expect("update v1");
  let parsed: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(
    parsed,
    json!({"version":2,"type":"diagram","blocks":[{"id":"main","source":"graph LR\n X --> Y"}]})
  );
  assert!(matches!(
    update_diagram_source(&PageType::Diagram, "garbage", 0, "b", None),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    update_diagram_source(
      &PageType::Diagram,
      &json!({"version":1,"type":"diagram","source":"a"}).to_string(),
      1,
      "b",
      None
    ),
    Err(PageError::DiagramNotFound)
  ));
}
