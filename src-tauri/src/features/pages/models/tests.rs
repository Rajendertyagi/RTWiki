use super::inputs::validate_title;
use super::*;

#[test]
fn page_type_union_is_exactly_buns_seven() {
  let strs: Vec<&str> = PageType::ALL.iter().map(|t| t.as_str()).collect();
  assert_eq!(
    strs,
    ["rich", "html", "diagram", "markdown", "code", "file", "render"]
  );
  assert!(is_page_type("rich"));
  assert!(!is_page_type("mindmap"), "retired type must be rejected");
  assert!(!is_page_type(""));
  assert_eq!(PageType::default(), PageType::Rich);
  assert!(matches!(
    PageType::parse("mindmap"),
    Err(PageError::UnknownPageType(ref v)) if v == "mindmap"
  ));
}

#[test]
fn note_identity_allowlists_match_bun_tuples() {
  let icons: Vec<&str> = NoteIcon::ALL.iter().map(|i| i.as_str()).collect();
  assert_eq!(
    icons,
    [
      "note", "book", "star", "heart", "idea", "question", "warning", "check", "code", "file",
      "folder", "calendar", "link", "photo", "music", "rocket"
    ]
  );
  let colors: Vec<&str> = NoteColor::ALL.iter().map(|c| c.as_str()).collect();
  assert_eq!(
    colors,
    [
      "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime", "yellow",
      "orange"
    ]
  );
  assert!(is_note_icon("rocket") && !is_note_icon("Rocket"));
  assert!(is_note_color("teal") && !is_note_color("#fff"));
  assert!(matches!(
    NoteColor::parse("magenta"),
    Err(PageError::UnknownNoteIdentity(ref v)) if v == "magenta"
  ));
}

#[test]
fn recovery_value_sets_are_the_closed_bun_sets() {
  assert_eq!(OperationKind::ALL.len(), 8);
  assert_eq!(
    OperationKind::PagePermanentDelete.as_str(),
    "page.permanent_delete"
  );
  assert_eq!(OperationStatus::Committed.as_str(), "committed");
  assert_eq!(RecoveryActor::LocalClient.as_str(), "local-client");
  assert_eq!(
    RevisionCaptureKind::BeforeSoftDelete.as_str(),
    "before_soft_delete"
  );
  assert!(OperationKind::from_str_exact("page.update").is_some());
  assert!(OperationKind::from_str_exact("page.delete").is_none());
  assert!(RecoveryActor::from_str_exact("root").is_none());
}

#[test]
fn title_length_counts_code_points_like_zod_v4() {
  // Zod v4 string length counts Unicode code points (probed against
  // the installed Bun build): 200 astral characters pass the 200 cap
  // even though they are 400 UTF-16 units; 201 do not.
  let at_cap = "\u{1F600}".repeat(200);
  assert_eq!(utf16_len(&at_cap), 400);
  assert!(validate_title(&at_cap).is_ok());
  let over_cap = "\u{1F600}".repeat(201);
  assert!(matches!(
    validate_title(&over_cap),
    Err(PageError::Validation(_))
  ));
  // BMP boundary unchanged: code points and UTF-16 units coincide.
  assert!(validate_title("").is_err());
  assert!(validate_title(&"x".repeat(200)).is_ok());
  assert!(validate_title(&"x".repeat(201)).is_err());
}

#[test]
fn schema_uuid_matches_probed_zod_rule() {
  // Accepted: v1–v8 with variant 8/9/a/b, nil, uppercase hex.
  assert!(is_schema_uuid("11111111-1111-1111-8111-111111111111"));
  assert!(is_schema_uuid("11111111-1111-8111-b111-111111111111"));
  assert!(is_schema_uuid("00000000-0000-0000-0000-000000000000"));
  // Max UUID: Zod 4.6.7 accepts the lowercase literal only (probed);
  // the uppercase form does not match the pattern's literal alternative.
  assert!(is_schema_uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"));
  assert!(!is_schema_uuid("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF"));
  assert!(!is_schema_uuid("ffffffff-ffff-ffff-ffff-fffffffffffF"));
  assert!(is_schema_uuid("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA"));
  // Rejected: version 0/9/a/f, variant 0/7/c/f, malformed shapes.
  assert!(!is_schema_uuid("11111111-1111-0111-8111-111111111111"));
  assert!(!is_schema_uuid("11111111-1111-9111-8111-111111111111"));
  assert!(!is_schema_uuid("11111111-1111-a111-8111-111111111111"));
  assert!(!is_schema_uuid("11111111-1111-4111-0111-111111111111"));
  assert!(!is_schema_uuid("11111111-1111-4111-c111-111111111111"));
  assert!(!is_schema_uuid("not-a-uuid"));
  assert!(!is_schema_uuid("11111111-1111-4111-8111-11111111111"));
  // The loose page-links predicate accepts any version/variant nibble.
  assert!(is_uuid("11111111-1111-9111-c111-111111111111"));
  assert!(!is_uuid("11111111-1111-4111-8111-11111111111g"));
}

#[test]
fn dto_validation_rules() {
  let mut create = CreatePageInput {
    title: "T".to_string(),
    page_type: PageType::Rich,
    content: String::new(),
    parent_id: None,
    icon: None,
    color: None,
    template_id: None,
    is_template: None,
    is_snippet: None,
  };
  assert!(create.validate().is_ok());
  create.title = String::new();
  assert!(create.validate().is_err());
  create.title = "T".to_string();
  create.parent_id = Some("nope".to_string());
  assert!(create.validate().is_err());
  create.parent_id = Some("11111111-1111-4111-8111-111111111111".to_string());
  assert!(create.validate().is_ok());

  let update = UpdatePageInput {
    title: None,
    content: None,
    version: 0,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  };
  assert!(matches!(
    update.validate(),
    Err(PageError::Validation(ref m)) if m.contains("version is required")
  ));
  assert!(update.is_noop());
  let update = UpdatePageInput {
    version: 1,
    icon: Some(None),
    ..update
  };
  assert!(update.validate().is_ok());
  assert!(!update.is_noop(), "clearing an icon is a real change");

  let mv = PageMoveInput {
    new_parent_id: None,
    new_position: -1,
  };
  assert!(mv.validate().is_err());
  let mv = PageMoveInput {
    new_parent_id: None,
    new_position: 0,
  };
  assert!(mv.validate().is_ok());

  let batch = BatchDeletePagesInput { ids: vec![] };
  assert!(batch.validate().is_err());
  let batch = BatchDeletePagesInput {
    ids: vec!["11111111-1111-4111-8111-111111111111".to_string()],
  };
  assert!(batch.validate().is_ok());
}

#[test]
fn update_icon_color_deserialize_distinguishes_omitted_null_and_value() {
  // Omitted -> None (untouched). `version` is required, so every
  // payload carries it; the identity keys are what vary.
  let omitted: UpdatePageInput =
    serde_json::from_str(r#"{"version":1}"#).expect("omitted identity parses");
  assert_eq!(omitted.icon, None);
  assert_eq!(omitted.color, None);
  assert!(omitted.is_noop());

  // JSON null -> Some(None) (clear): a real change, not a no-op.
  let cleared: UpdatePageInput = serde_json::from_str(r#"{"version":1,"icon":null,"color":null}"#)
    .expect("null identity parses");
  assert_eq!(cleared.icon, Some(None));
  assert_eq!(cleared.color, Some(None));
  assert!(!cleared.is_noop(), "clearing identity is a real change");

  // Value -> Some(Some(v)) (set).
  let set: UpdatePageInput = serde_json::from_str(r#"{"version":1,"icon":"star","color":"teal"}"#)
    .expect("valued identity parses");
  assert_eq!(set.icon, Some(Some(NoteIcon::Star)));
  assert_eq!(set.color, Some(Some(NoteColor::Teal)));

  // The three states are pairwise distinct for each field.
  assert_ne!(omitted.icon, cleared.icon);
  assert_ne!(cleared.icon, set.icon);
  assert_ne!(omitted.icon, set.icon);
  assert_ne!(omitted.color, cleared.color);
  assert_ne!(cleared.color, set.color);
  assert_ne!(omitted.color, set.color);

  // Mixed payloads keep each field independent.
  let mixed: UpdatePageInput = serde_json::from_str(r#"{"version":1,"icon":null,"color":"red"}"#)
    .expect("mixed identity parses");
  assert_eq!(mixed.icon, Some(None));
  assert_eq!(mixed.color, Some(Some(NoteColor::Red)));
  let mixed2: UpdatePageInput =
    serde_json::from_str(r#"{"version":1,"icon":"rocket"}"#).expect("icon-only identity parses");
  assert_eq!(mixed2.icon, Some(Some(NoteIcon::Rocket)));
  assert_eq!(mixed2.color, None);
}

#[test]
fn internal_link_href_rules() {
  assert_eq!(
    parse_internal_link_href("#/page/11111111-1111-4111-8111-111111111111"),
    Some("11111111-1111-4111-8111-111111111111".to_string())
  );
  // Loose 8+ rule: short ids rejected, non-8-char ids accepted.
  assert_eq!(parse_internal_link_href("#/page/short"), None);
  assert_eq!(
    parse_internal_link_href("#/page/12345678"),
    Some("12345678".to_string())
  );
  assert_eq!(parse_internal_link_href("https://example.com"), None);
  assert_eq!(build_internal_link_href("abc12345"), "#/page/abc12345");
}

#[test]
fn extract_page_links_walks_content_and_children_only() {
  let doc = r##"[{"type":"paragraph","content":[{"type":"text","text":"see "},{"type":"link","href":"#/page/aaaaaaaa-1111-4111-8111-111111111111","content":[{"type":"text","text":"A"}]}]}]"##;
  assert_eq!(
    extract_page_links(doc),
    ["aaaaaaaa-1111-4111-8111-111111111111"]
  );
  // Malformed and non-array inputs are total: empty.
  assert!(extract_page_links("not json").is_empty());
  assert!(extract_page_links(r#"{"blocks":[]}"#).is_empty());
  // Plain text resembling a link is never indexed.
  let prose = r##"[{"type":"paragraph","content":[{"type":"text","text":"#/page/aaaaaaaa-1111-4111-8111-111111111111"}]}]"##;
  assert!(extract_page_links(prose).is_empty());
  // Duplicates collapse, first-seen order kept.
  let dup = r##"[{"type":"paragraph","content":[{"type":"link","href":"#/page/bbbbbbbb-1111-4111-8111-111111111111","content":[]},{"type":"link","href":"#/page/bbbbbbbb-1111-4111-8111-111111111111","content":[]}]}]"##;
  assert_eq!(
    extract_page_links(dup),
    ["bbbbbbbb-1111-4111-8111-111111111111"]
  );
}

#[test]
fn iterative_json_parser_accepts_valid_and_rejects_malformed() {
  // Valid shapes, including escapes, numbers and nesting.
  let v = parse_stored_json(r#"{"a":[1,-2.5e3,true,false,null,"x\nAé"],"b":{}}"#)
    .expect("valid doc parses");
  assert_eq!(v["a"][5], Value::String("x\nAé".to_string()));
  assert_eq!(v["a"][1], serde_json::json!(-2.5e3));
  assert_eq!(
    parse_stored_json("  [1, 2]  "),
    Some(serde_json::json!([1, 2]))
  );
  assert_eq!(
    parse_stored_json(r#""\ud83d\ude00""#),
    Some(Value::String("😀".to_string()))
  );
  // Duplicate keys: last wins (JSON.parse semantics).
  assert_eq!(
    parse_stored_json(r#"{"k":1,"k":2}"#).expect("dup keys")["k"],
    serde_json::json!(2)
  );
  // Malformed inputs are total: None.
  for bad in [
    "",
    " ",
    "[1,]",
    "{\"a\":1,}",
    "{\"a\"}",
    "{\"a\":}",
    "[1 2]",
    "tru",
    "01",
    "1.",
    ".5",
    "\"unterminated",
    "\"bad\\xescape\"",
    "[1,2",
    "{\"a\":1",
    "123abc",
    "[1]]",
    "{'single':1}",
  ] {
    assert!(parse_stored_json(bad).is_none(), "must reject: {bad:?}");
  }
  // Deep nesting parses without recursion (100k levels). The tree
  // must be released iteratively: a plain drop recurses and would
  // overflow — exactly what `release_stored_json` exists for.
  let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
  let parsed = parse_stored_json(&deep).expect("deep doc parses");
  release_stored_json(parsed);
}

/// A malformed deep document must be rejected without overflowing the
/// stack: every error exit has to dismantle the partial tree
/// iteratively. Runs on the normal test thread (no enlarged stack).
#[test]
fn iterative_json_parser_rejects_unclosed_deep_document_without_overflow() {
  // Bare unclosed openers: a deep partial stack.
  assert!(parse_stored_json(&"[".repeat(100_000)).is_none());
  // Unclosed after many closers: the stack then holds a deeply nested
  // completed value, so a recursive drop of it would overflow.
  let n = 100_000;
  let nested = format!("{}1{}", "[".repeat(n), "]".repeat(n - 1));
  assert!(parse_stored_json(&nested).is_none());
}

/// Trailing garbage after a fully built 100k-deep tree fails once the
/// tree exists, so this specifically proves the error-path drop is
/// iterative. Runs on the normal test thread (no enlarged stack).
#[test]
fn iterative_json_parser_rejects_deep_document_with_trailing_garbage_without_overflow() {
  let n = 100_000;
  let doc = format!("{}{}X", "[".repeat(n), "]".repeat(n));
  assert!(parse_stored_json(&doc).is_none());
}

#[test]
fn find_link_context_returns_surrounding_text() {
  let target = "aaaaaaaa-1111-4111-8111-111111111111";
  let doc = format!(
    r##"[{{"type":"paragraph","content":[{{"type":"text","text":"Before "}},{{"type":"link","href":"#/page/{target}","content":[{{"type":"text","text":"the link"}}]}}]}}]"##
  );
  // Bun appends a space after each text node (`${buffer}${text} `),
  // so the snippet keeps the text's own trailing space plus the
  // appended one: "Before  the link" with two spaces. Preserved.
  assert_eq!(
    find_link_context(&doc, target),
    Some("Before  the link".to_string())
  );
  assert_eq!(find_link_context(&doc, "missing-target"), None);
  assert_eq!(find_link_context("not json", target), None);
}
