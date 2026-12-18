use super::*;
use serde_json::json;

fn rich(doc: &Value) -> String {
  extract_searchable_rich(&doc.to_string())
}

// --- HTML (mirrors tests/search-extraction.test.ts) ---

/// The body selector is parsed once into a static and reused: repeated
/// extraction over the same input stays identical (and exercises the
/// cached selector path on every call after the first).
#[test]
fn html_extraction_is_stable_across_calls() {
  let html = "<html><body><p>Hello <b>world</b></p></body></html>";
  let first = extract_searchable_html(html);
  assert_eq!(first, "Hello world");
  for _ in 0..3 {
    assert_eq!(extract_searchable_html(html), first);
  }
}

#[test]
fn html_indexes_visible_text_only() {
  assert_eq!(extract_searchable_html("<p>Hello World</p>"), "Hello World");
  let text = extract_searchable_html("<div class=\"x\"><b>Bold</b> and <i>italic</i></div>");
  assert_eq!(text, "Bold and italic");
  assert!(!text.contains('<') && !text.contains("div") && !text.contains("class"));
}

#[test]
fn html_excludes_script_style_comments_and_templates() {
  assert_eq!(
    extract_searchable_html("<p>Visible</p><script>var secretToken = \"scriptonly\";</script>"),
    "Visible"
  );
  assert_eq!(
    extract_searchable_html("<style>.hiddenStyleProbe { color: red; }</style><p>Visible</p>"),
    "Visible"
  );
  assert_eq!(
    extract_searchable_html("<!-- commentOnlyMarker --><p>Visible</p>"),
    "Visible"
  );
  assert_eq!(
    extract_searchable_html("<template><span>templateOnlyMarker</span></template><p>Visible</p>"),
    "Visible"
  );
}

/// The subtree walk skips excluded elements whole: text around and
/// between them is kept in document order, and nothing inside
/// script/style/template ever reaches the output.
#[test]
fn html_skips_excluded_subtrees_keeping_surrounding_text() {
  let html = concat!(
    "<p>before</p>",
    "<script>var scriptOnlyMarker = 1;</script>",
    "<style>.styleOnlyMarker { color: red; }</style>",
    "<template><span>templateOnlyMarker</span><p>templateNestedMarker</p></template>",
    "<div>alpha<script>scriptInsideMarker</script>beta",
    "<style>.styleInsideMarker {}</style>gamma</div>",
    "<p>after</p>",
  );
  let text = extract_searchable_html(html);
  assert_eq!(text, "before alpha beta gamma after");
  for marker in [
    "scriptOnlyMarker",
    "styleOnlyMarker",
    "templateOnlyMarker",
    "templateNestedMarker",
    "scriptInsideMarker",
    "styleInsideMarker",
  ] {
    assert!(!text.contains(marker), "excluded text leaked: {marker}");
  }
}

/// Deep nesting is walked with an explicit stack, so depth is bounded by
/// the heap: 10,000 levels parse and extract without recursion, and an
/// excluded subtree down there is still skipped.
#[test]
fn html_extraction_handles_deep_nesting_iteratively() {
  const DEPTH: usize = 10_000;
  let mut html = "<div>".repeat(DEPTH);
  html.push_str("deepTextMarker");
  html.push_str("<script>deepScriptMarker</script>");
  html.push_str(&"</div>".repeat(DEPTH));
  let text = extract_searchable_html(&html);
  assert_eq!(text, "deepTextMarker");
}

#[test]
fn html_decodes_entities_and_skips_head() {
  assert_eq!(
    extract_searchable_html("<p>Tom &amp; Jerry &lt;3 &#65;&#66;</p>"),
    "Tom & Jerry <3 AB"
  );
  let text = extract_searchable_html(
      "<!DOCTYPE html><html><head><title>Doc Title</title><meta charset=\"utf-8\"></head><body><h1>Body Heading</h1><p>Body text</p></body></html>",
    );
  assert_eq!(text, "Body Heading Body text");
}

#[test]
fn html_collapses_whitespace_tolerates_malformed_and_caps() {
  assert_eq!(
    extract_searchable_html("<p>Alpha</p>\n<p>Beta</p>\t\t<p>Gamma</p>"),
    "Alpha Beta Gamma"
  );
  let text = extract_searchable_html("<p>unclosed <div>messy <b>nesting");
  assert!(text.contains("unclosed") && text.contains("messy") && text.contains("nesting"));
  let huge = format!("<p>{}</p>", "word ".repeat(50_000));
  assert_eq!(
    utf16_len(&extract_searchable_html(&huge)),
    SEARCH_EXTRACTION_MAX_CHARS
  );
}

// --- Per-type resolution ---

#[test]
fn rich_content_never_indexes_raw_json() {
  let text = extract_searchable_content(
    &PageType::Rich,
    r#"[{"type":"paragraph","content":[{"type":"text","text":"rich words"}]}]"#,
  );
  assert_eq!(text, "rich words");
  assert!(!text.contains("\"type\"") && !text.contains("content"));
}

#[test]
fn html_content_requires_canonical_v3() {
  let canonical = json!({
      "version": 3,
      "html": "<p>quantum entanglement</p><style>.x{}</style><script>console.log(\"jsOnly\")</script>",
      "jsEnabled": false
    })
    .to_string();
  let text = extract_searchable_content(&PageType::Html, &canonical);
  assert_eq!(text, "quantum entanglement");
  assert!(!text.contains("color") && !text.contains("jsOnly"));
  assert_eq!(
    extract_searchable_content(&PageType::Html, "<p>pre-canonical garbage</p>"),
    ""
  );
  assert_eq!(
    extract_searchable_content(&PageType::Html, "not json at all"),
    ""
  );
  assert_eq!(
    extract_searchable_content(&PageType::Html, r#"{"version":1,"css":"only"}"#),
    ""
  );
}

#[test]
fn diagram_code_file_render_resolution() {
  // Diagram source is deliberately not indexed.
  assert_eq!(
    extract_searchable_content(&PageType::Diagram, r#"{"version":1,"source":"graph TD"}"#),
    ""
  );
  // Code: source only, language metadata excluded.
  let code = json!({"version":1,"language":"rust","source":"fn main() {}"}).to_string();
  assert_eq!(
    extract_searchable_content(&PageType::Code, &code),
    "fn main() {}"
  );
  // File: displayName + detectedFormat, never the URL.
  let file = json!({
    "version":1,
    "attachmentUrl":"/api/attachments/secret-id/view",
    "displayName":"Quarterly Report",
    "detectedFormat":"pdf"
  })
  .to_string();
  let text = extract_searchable_content(&PageType::File, &file);
  assert_eq!(text, "Quarterly Report pdf");
  assert!(!text.contains("secret-id"));
  // Render: source as plain text.
  let render = json!({"version":1,"source":"export default () => <p>hi</p>"}).to_string();
  assert_eq!(
    extract_searchable_content(&PageType::Render, &render),
    "export default () => <p>hi</p>"
  );
  // Malformed stored content indexes empty for every typed branch.
  for ty in [
    PageType::Code,
    PageType::File,
    PageType::Render,
    PageType::Markdown,
  ] {
    assert_eq!(extract_searchable_content(&ty, "not json"), "");
  }
}

// --- Markdown comments (mirrors Bun M7a/M7a2 cases) ---

fn markdown_index(md: &str) -> String {
  let stored = json!({"version":1,"markdown":md}).to_string();
  extract_searchable_content(&PageType::Markdown, &stored)
}

#[test]
fn markdown_strips_inline_and_block_comments() {
  assert_eq!(markdown_index("Visible %%secret%% text"), "Visible  text");
  let block = markdown_index("Visible\n\n%%\nsecretblock\n%%\nAfter words");
  assert!(block.contains("Visible") && block.contains("After words"));
  assert!(!block.contains("secretblock") && !block.contains("%%"));
  let trailing = markdown_index("%%\nsecret\n%%trailingword here");
  assert!(trailing.contains("trailingword") && !trailing.contains("secret"));
  let unclosed = markdown_index("Visible\n\n%%\nsecretforever");
  assert!(unclosed.contains("Visible") && !unclosed.contains("secretforever"));
  assert_eq!(markdown_index("x %%a%b%% y"), "x  y");
}

#[test]
fn markdown_keeps_literal_percents_and_escapes() {
  assert!(markdown_index("Literal \\%%x%% here").contains("%%x%%"));
  assert_eq!(markdown_index("50% off today"), "50% off today");
  assert_eq!(markdown_index("a %20 b"), "a %20 b");
  assert_eq!(markdown_index("unmatched %% here"), "unmatched %% here");
}

#[test]
fn markdown_cap_applies_after_stripping() {
  let md = format!(
    "%%{}%%visibletail",
    "x".repeat(SEARCH_EXTRACTION_MAX_CHARS + 1000)
  );
  assert_eq!(markdown_index(&md), "visibletail");
}

// --- Rich extraction (mirrors Bun rich + nested suites) ---

#[test]
fn rich_collects_prose_types_and_link_text() {
  let doc = json!([
    {"type":"heading","props":{"level":1},"content":[{"type":"text","text":"Title Here"}]},
    {"type":"paragraph","content":[{"type":"text","text":"Body paragraph text"}]},
    {"type":"bulletListItem","content":[{"type":"text","text":"List item one"}]},
    {"type":"callout","props":{"variant":"warning"},"content":[{"type":"text","text":"Callout warning text"}]}
  ]);
  let text = rich(&doc);
  for needle in [
    "Title Here",
    "Body paragraph text",
    "List item one",
    "Callout warning text",
  ] {
    assert!(text.contains(needle), "missing {needle} in {text}");
  }
  let linked = json!([{
    "type":"paragraph",
    "content":[
      {"type":"text","text":"See "},
      {"type":"link","content":[{"type":"text","text":"the documentation"}],"href":"https://example.com"},
      {"type":"text","text":" for details"}
    ]
  }]);
  assert_eq!(rich(&linked), "See the documentation for details");
}

#[test]
fn rich_table_all_cell_shapes() {
  // Bare inline-array cells (partial/insert shape).
  let bare = json!([{
    "type":"table",
    "content":{"type":"tableContent","rows":[{"cells":[["Header A"],["Header B"]]},{"cells":[["Cell one"],["Cell two"]]}]}
  }]);
  let text = rich(&bare);
  for needle in ["Header A", "Header B", "Cell one", "Cell two"] {
    assert!(text.contains(needle), "missing {needle} in {text}");
  }
  // Stored tableCell shape.
  let cell = |t: &str| json!({"type":"tableCell","props":{},"content":[{"type":"text","text":t}]});
  let stored = json!([{
    "type":"table",
    "content":{"type":"tableContent","rows":[{"cells":[cell("Header A"),cell("Header B")]},{"cells":[cell("Cell one"),cell("Cell two")]}]}
  }]);
  assert_eq!(rich(&stored), "Header A Header B Cell one Cell two");
  // Link inside a cell contributes its text, never the href.
  let linked = json!([{
    "type":"table",
    "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"link","href":"https://example.com/spec","content":[{"type":"text","text":"the specification"}]}]}]}]}
  }]);
  let text = rich(&linked);
  assert!(text.contains("the specification") && !text.contains("example.com"));
}

#[test]
fn rich_withholds_formula_diagram_unknown_and_marker_payloads() {
  let doc = json!([
    {"type":"mathBlock","content":"E = mc^2"},
    {"type":"diagram","content":"graph TD; A-->B"},
    {"type":"mindMap","content":"mindmap\n root"},
    {"type":"hologramBlock","content":[{"type":"text","text":"future prose"}]},
    {"type":"paragraph","content":[{"type":"text","text":"Visible prose only"}]}
  ]);
  let text = rich(&doc);
  assert_eq!(text, "Visible prose only");
  for banned in ["mc^2", "graph TD", "mindmap", "future prose"] {
    assert!(!text.contains(banned), "leaked {banned}");
  }
  // Marker payload withheld in both string and array forms.
  let marker_string = json!([
    {"type":"codeBlock","props":{"language":"json"},"content":"[unsupported block preserved below]\n{\"type\":\"futureBlock\"}"},
    {"type":"paragraph","content":[{"type":"text","text":"Real text"}]}
  ]);
  assert_eq!(rich(&marker_string), "Real text");
  let marker_array = json!([
    {"type":"paragraph","content":[{"type":"text","text":"Real prose."}]},
    {"type":"codeBlock","props":{"language":"json"},"content":[{"type":"text","text":"[unsupported block preserved below]\n{\"type\":\"futureBlock\"}"}]}
  ]);
  assert_eq!(rich(&marker_array), "Real prose.");
  // Array-form formula source is withheld too.
  let math_array = json!([
    {"type":"mathBlock","props":{},"content":[{"type":"text","text":"E=mc^2"}]}
  ]);
  assert_eq!(rich(&math_array), "");
}

#[test]
fn rich_indexes_code_blocks_and_captions() {
  let string_form = json!([{"type":"codeBlock","props":{"language":"ts"},"content":"const x = 1"}]);
  assert!(rich(&string_form).contains("const x = 1"));
  let array_form = json!([{"type":"codeBlock","props":{"language":"ts"},"content":[{"type":"text","text":"const real = 1"}]}]);
  assert_eq!(rich(&array_form), "const real = 1");
  let captioned = json!([{"id":"i1","type":"image","props":{"url":"/api/attachments/x","caption":"Revenue by quarter, 2024"},"children":[]}]);
  let text = rich(&captioned);
  assert_eq!(text, "Revenue by quarter, 2024");
  assert!(!text.contains("attachments"), "URL must never be indexed");
}

// Array content is collected once and reused: the exact output must not
// gain a duplicate copy of the block's text from the marker check.
#[test]
fn rich_paragraph_and_heading_indexed_once_exact() {
  let doc = json!([
    {"type":"heading","props":{"level":1},"content":[{"type":"text","text":"Heading Once"}]},
    {"type":"paragraph","content":[{"type":"text","text":"Paragraph Once"}]}
  ]);
  assert_eq!(rich(&doc), "Heading Once Paragraph Once");
  // Multi-chunk inline content stays one contiguous string per block.
  let linked = json!([{
    "type":"paragraph",
    "content":[
      {"type":"text","text":"See "},
      {"type":"link","href":"https://example.com","content":[{"type":"text","text":"the docs"}]},
      {"type":"text","text":" now"}
    ]
  }]);
  assert_eq!(rich(&linked), "See the docs now");
}

#[test]
fn rich_code_block_indexed_once_exact() {
  // Array form: chunks are joined exactly once, in order.
  let array_form = json!([{"type":"codeBlock","props":{"language":"ts"},"content":[
    {"type":"text","text":"const a = 1;"},
    {"type":"text","text":"const b = 2;"}
  ]}]);
  assert_eq!(rich(&array_form), "const a = 1; const b = 2;");
  // Bare-string partial form.
  let string_form =
    json!([{"type":"codeBlock","props":{"language":"ts"},"content":"plain string code"}]);
  assert_eq!(rich(&string_form), "plain string code");
  // Empty array form contributes nothing.
  let empty = json!([{"type":"codeBlock","content":[]}]);
  assert_eq!(rich(&empty), "");
}

#[test]
fn rich_preserved_marker_payload_stays_withheld_both_forms() {
  let marker = "[unsupported block preserved below]";
  let string_form = json!([
    {"type":"codeBlock","props":{"language":"json"},"content":format!("{marker}\n{{\"type\":\"futureBlock\"}}")},
    {"type":"paragraph","content":[{"type":"text","text":"After string"}]}
  ]);
  assert_eq!(rich(&string_form), "After string");
  let array_form = json!([
    {"type":"codeBlock","props":{"language":"json"},"content":[{"type":"text","text":format!("{marker}\n{{\"type\":\"futureBlock\"}}")}]},
    {"type":"paragraph","content":[{"type":"text","text":"After array"}]}
  ]);
  assert_eq!(rich(&array_form), "After array");
  // The marker check applies to every array-content block, not only codeBlock.
  let prose_array = json!([
    {"type":"paragraph","content":[{"type":"text","text":marker},{"type":"text","text":"payload"}]},
    {"type":"paragraph","content":[{"type":"text","text":"Visible"}]}
  ]);
  assert_eq!(rich(&prose_array), "Visible");
}

#[test]
fn rich_table_and_callout_output_unchanged() {
  let doc = json!([
    {"type":"callout","props":{"variant":"info","caption":"Callout caption"},"content":[{"type":"text","text":"Callout body"}]},
    {"type":"table","content":{"type":"tableContent","rows":[
      {"cells":[
        {"type":"tableCell","props":{},"content":[{"type":"text","text":"Cell A"}]},
        {"type":"tableCell","props":{},"content":[{"type":"text","text":"Cell B"}]}
      ]},
      {"cells":[["Bare C"],["Bare D"]]}
    ]}}
  ]);
  assert_eq!(
    rich(&doc),
    "Callout caption Callout body Cell A Cell B Bare C Bare D"
  );
}

#[test]
fn rich_nested_blocks_tables_and_depth_cap() {
  // Text inside list children and a nested table.
  let doc = json!([{
    "type":"bulletListItem","props":{},
    "content":[{"type":"text","text":"Budget summary"}],
    "children":[{
      "type":"table","props":{},
      "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"text","text":"Region"}]}]},{"cells":[{"type":"tableCell","props":{},"content":[{"type":"text","text":"4100"}]}]}]},
      "children":[]
    }]
  }]);
  let text = rich(&doc);
  for needle in ["Budget summary", "Region", "4100"] {
    assert!(text.contains(needle), "missing {needle} in {text}");
  }
  // Several levels deep, exact join order.
  let deep = json!([{
    "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level one"}],
    "children":[{
      "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level two"}],
      "children":[{
        "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level three"}],
        "children":[{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"level four marker"}],"children":[]}]
      }]
    }]
  }]);
  assert_eq!(
    rich(&deep),
    "level one level two level three level four marker"
  );
  // Empty/text-free and malformed inputs.
  assert_eq!(extract_searchable_rich("not json at all"), "");
  assert_eq!(extract_searchable_rich(r#"{"blocks":"nope"}"#), "");
  assert_eq!(
    extract_searchable_rich(r#"[null, 7, "str", [{"no":"type"}]]"#),
    ""
  );
  let empty = json!([
    {"type":"paragraph"},
    {"type":"paragraph","props":{},"content":[]},
    {"type":"divider","children":[]},
    {"type":"table","content":{},"children":[]}
  ]);
  assert_eq!(rich(&empty), "");
}

fn nested_list_json(wrapper_levels: usize, leaf_text: &str) -> String {
  // String-built (like Bun's helper) so depth is exact: leaf at depth
  // `wrapper_levels`, top-level block at depth 0.
  let mut node = format!(
    r#"{{"type":"bulletListItem","props":{{}},"content":[{{"type":"text","text":"{leaf_text}"}}],"children":[]}}"#
  );
  for level in (0..wrapper_levels).rev() {
    node = format!(
      r#"{{"type":"bulletListItem","props":{{}},"content":[{{"type":"text","text":"level {level} marker"}}],"children":[{node}]}}"#
    );
  }
  format!("[{node}]")
}

#[test]
fn rich_depth_cap_boundary_matches_bun() {
  let at_cap = nested_list_json(SEARCH_MAX_BLOCK_DEPTH, "AT THE CAP");
  assert!(extract_searchable_rich(&at_cap).contains("AT THE CAP"));
  let past_cap = nested_list_json(SEARCH_MAX_BLOCK_DEPTH + 1, "PAST THE CAP");
  let text = extract_searchable_rich(&past_cap);
  assert!(text.contains("level 0 marker"));
  assert!(text.contains(&format!("level {SEARCH_MAX_BLOCK_DEPTH} marker")));
  assert!(!text.contains("PAST THE CAP"));
}

#[test]
fn rich_pathological_depth_neither_crashes_nor_loses_outer_text() {
  // 100,000-deep nesting as a raw string (JSON.parse accepts it in
  // Bun; serde_json's iterative parser must too, and the capped walk
  // keeps only what it read within the cap).
  let open = r#"{"type":"bulletListItem","props":{},"content":[],"children":["#;
  let close = "]}";
  let outer = r#"{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"OUTER PROSE","styles":{}}],"children":["#;
  let leaf = r#"{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"UNREACHABLE","styles":{}}],"children":[]}"#;
  let stored = format!(
    "[{}{}{}{}]",
    outer,
    open.repeat(99_999),
    leaf,
    close.repeat(100_000)
  );
  assert_eq!(extract_searchable_rich(&stored), "OUTER PROSE");

  // Deeply nested inline link content likewise.
  let link = r#"{"type":"link","href":"https://example.com","content":["#;
  let inline_leaf = r#"{"type":"text","text":"INLINE CORE","styles":{}}"#;
  let inline_head = r#"{"type":"text","text":"INLINE OUTER","styles":{}}"#;
  let stored_inline = format!(
    r#"[{{"type":"paragraph","props":{{}},"content":[{inline_head},{link_open}{inline_leaf}{link_close}],"children":[]}}]"#,
    link_open = link.repeat(100_000),
    link_close = "]}".repeat(100_000)
  );
  assert_eq!(extract_searchable_rich(&stored_inline), "INLINE OUTER");
}

#[test]
fn rich_caps_at_centralized_limit() {
  let doc = json!([{"type":"paragraph","content":[{"type":"text","text":"word ".repeat(50_000)}]}]);
  assert_eq!(utf16_len(&rich(&doc)), SEARCH_EXTRACTION_MAX_CHARS);
}

// --- Composition (mirrors tests/attachment-search.test.ts rules) ---

#[test]
fn compose_caps_total_with_page_text_first() {
  assert_eq!(compose_searchable_content("page", &[]), "page");
  assert_eq!(
    compose_searchable_content("page", &["doc one".to_string(), "doc two".to_string()]),
    "page\n\ndoc one\n\ndoc two"
  );
  // Empty sources are skipped without leaving separators behind.
  assert_eq!(
    compose_searchable_content("", &["only".to_string(), String::new()]),
    "only"
  );
  // Page text survives whole; attachment text truncates at the cap.
  let page = "p".repeat(SEARCH_INDEX_MAX_CHARS - 10);
  let composed = compose_searchable_content(&page, &["a".repeat(100)]);
  assert_eq!(utf16_len(&composed), SEARCH_INDEX_MAX_CHARS);
  assert!(composed.starts_with("pppp"));
  // Deterministic: identical inputs produce identical rows.
  let again = compose_searchable_content(&page, &["a".repeat(100)]);
  assert_eq!(composed, again);
}
