use super::*;

#[tokio::test]
async fn conversion_pairs_and_transforms() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Closed pair list.
  assert!(service::can_convert_page(&PageType::File, &PageType::Html));
  assert!(service::can_convert_page(&PageType::Html, &PageType::Code));
  assert!(service::can_convert_page(
    &PageType::Code,
    &PageType::Markdown
  ));
  assert!(service::can_convert_page(
    &PageType::Code,
    &PageType::Render
  ));
  assert!(!service::can_convert_page(&PageType::Rich, &PageType::Html));
  assert!(!service::can_convert_page(&PageType::Code, &PageType::Html));
  assert!(!service::can_convert_page(&PageType::Rich, &PageType::Rich));

  // file -> html (lossy, JS never enabled, attachment kept).
  let attachment_id = pid(900);
  seed_attachment(
    &worker,
    &attachment_id,
    "searchable attachment words",
    "lecture.pdf",
  )
  .await;
  let file_content = json!({
    "version":1,
    "attachmentUrl":format!("/api/attachments/{attachment_id}"),
    "displayName":"lecture.pdf",
    "detectedFormat":"application/pdf"
  })
  .to_string();
  let source = service::create_page(
    &worker,
    &create_input("Lecture", PageType::File, &file_content),
  )
  .await
  .expect("file note");
  let result = service::convert_page(
    &worker,
    &source.id,
    &ConvertPageInput {
      target_type: PageType::Html,
      expected_version: source.version,
    },
  )
  .await
  .expect("convert")
  .expect("converted");
  assert_eq!(result.page.page_type, PageType::Html);
  assert_eq!(result.page.id, source.id);
  assert!(result.conversion.lossy);
  assert_eq!(
    result.warning.as_deref(),
    Some(service::CONVERSION_LOSSY_WARNING)
  );
  let parsed = service::parse_html_content(&result.page.content).expect("html parses");
  assert!(!parsed.js_enabled, "conversions never enable JS");
  assert!(parsed
    .html
    .contains(&format!("/api/attachments/{attachment_id}/view")));
  assert!(parsed.html.contains("lecture.pdf"));
  // The original is preserved in a restorable revision.
  let revs = service::list_page_revisions(&worker, &source.id, None)
    .await
    .expect("revs");
  assert_eq!(revs[0].page_type, PageType::File);
  assert_eq!(revs[0].content, source.content);
  let restored = service::restore_page(
    &worker,
    &source.id,
    &ServiceRestorePageInput {
      revision_id: Some(revs[0].id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("restore revision")
  .expect("restored");
  assert_eq!(restored.page_type, PageType::File);

  // file -> html with the attachment gone: refused, page untouched.
  let orphan_content = json!({
    "version":1,
    "attachmentUrl":format!("/api/attachments/{}", pid(901)),
    "displayName":"gone.pdf",
    "detectedFormat":"application/pdf"
  })
  .to_string();
  let orphan = service::create_page(
    &worker,
    &create_input("Orphan", PageType::File, &orphan_content),
  )
  .await
  .expect("orphan file note");
  let err = service::convert_page(
    &worker,
    &orphan.id,
    &ConvertPageInput {
      target_type: PageType::Html,
      expected_version: orphan.version,
    },
  )
  .await
  .expect_err("missing attachment must refuse");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "The file for this Document is no longer available."),
    "got {err:?}"
  );
  let after = service::get_page(&worker, &orphan.id)
    .await
    .expect("get")
    .expect("exists");
  assert_eq!(after.version, orphan.version);
  assert_eq!(
    service::list_page_revisions(&worker, &orphan.id, None)
      .await
      .expect("revs")
      .len(),
    0
  );

  // html -> code (lossy): the authored HTML becomes inert source.
  let html_source = service::create_page(
    &worker,
    &create_input(
      "Page",
      PageType::Html,
      &json!({"version":3,"html":"<h1>Hello</h1><style>h1{color:red}</style>","jsEnabled":true})
        .to_string(),
    ),
  )
  .await
  .expect("html page");
  let result = service::convert_page(
    &worker,
    &html_source.id,
    &ConvertPageInput {
      target_type: PageType::Code,
      expected_version: html_source.version,
    },
  )
  .await
  .expect("convert html")
  .expect("converted");
  let code = service::parse_code_content(&result.page.content).expect("code parses");
  assert_eq!(code.language, "html");
  assert_eq!(code.source, "<h1>Hello</h1><style>h1{color:red}</style>");
  assert!(result.conversion.lossy);

  // code -> markdown: lossless only for markdown-language notes.
  let md_code = service::create_page(
    &worker,
    &create_input(
      "Doc",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "markdown".to_string(),
        source: "# Heading\n\nText".to_string(),
      }),
    ),
  )
  .await
  .expect("code md");
  let result = service::convert_page(
    &worker,
    &md_code.id,
    &ConvertPageInput {
      target_type: PageType::Markdown,
      expected_version: md_code.version,
    },
  )
  .await
  .expect("convert md")
  .expect("converted");
  assert!(!result.conversion.lossy);
  assert_eq!(result.warning, None);
  assert_eq!(
    service::parse_markdown_page_content(&result.page.content).expect("md parses"),
    "# Heading\n\nText"
  );

  let py_code = service::create_page(
    &worker,
    &create_input(
      "Script",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "python".to_string(),
        source: "print(\"hi\")".to_string(),
      }),
    ),
  )
  .await
  .expect("code py");
  let result = service::convert_page(
    &worker,
    &py_code.id,
    &ConvertPageInput {
      target_type: PageType::Markdown,
      expected_version: py_code.version,
    },
  )
  .await
  .expect("convert py")
  .expect("converted");
  assert!(result.conversion.lossy);
  assert_eq!(
    result.warning.as_deref(),
    Some(service::CONVERSION_LOSSY_WARNING)
  );

  // code -> render: source moves into the Render Note itself.
  let widget = service::create_page(
    &worker,
    &create_input(
      "Widget",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "jsx".to_string(),
        source: "export default function Widget(){ return <div>Hello</div>; }".to_string(),
      }),
    ),
  )
  .await
  .expect("widget");
  let result = service::convert_page(
    &worker,
    &widget.id,
    &ConvertPageInput {
      target_type: PageType::Render,
      expected_version: widget.version,
    },
  )
  .await
  .expect("convert render")
  .expect("converted");
  assert!(!result.conversion.lossy);
  let render = service::parse_render_content(&result.page.content).expect("render parses");
  assert_eq!(
    render.source,
    "export default function Widget(){ return <div>Hello</div>; }"
  );
  assert_eq!(render.mode, "component");
  assert!(!render.enabled);
  assert_eq!(render.language, "jsx");

  // Stale version: conflict before any write or revision.
  let err = service::convert_page(
    &worker,
    &widget.id,
    &ConvertPageInput {
      target_type: PageType::Markdown,
      expected_version: 99,
    },
  )
  .await
  .expect_err("stale convert");
  assert!(
    matches!(err, PageError::VersionConflict { .. }),
    "got {err:?}"
  );

  // Unavailable pair.
  let rich = service::create_page(
    &worker,
    &create_input("Rich", PageType::Rich, &rich_doc("r")),
  )
  .await
  .expect("rich");
  let err = service::convert_page(
    &worker,
    &rich.id,
    &ConvertPageInput {
      target_type: PageType::Html,
      expected_version: rich.version,
    },
  )
  .await
  .expect_err("unavailable pair");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Conversion from rich to html is not available."),
    "got {err:?}"
  );

  // Missing page: None.
  let missing = service::convert_page(
    &worker,
    &pid(999),
    &ConvertPageInput {
      target_type: PageType::Html,
      expected_version: 1,
    },
  )
  .await
  .expect("missing convert");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (12) List backlink counts + backlink snippets merge.
#[tokio::test]
async fn per_type_validation_and_starters() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // HTML: empty create becomes the canonical empty document.
  let html = service::create_page(&worker, &create_input("H", PageType::Html, ""))
    .await
    .expect("html starter");
  let parsed = service::parse_html_content(&html.content).expect("starter parses");
  assert!(parsed.js_enabled);
  assert!(parsed.html.contains("<!DOCTYPE html>"));

  // HTML: wrong version and unknown keys carry Zod's exact messages.
  let err = service::create_page(
    &worker,
    &create_input(
      "H2",
      PageType::Html,
      "{\"version\":2,\"html\":\"\",\"jsEnabled\":false}",
    ),
  )
  .await
  .expect_err("wrong version");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Invalid input: expected 3"),
    "got {err:?}"
  );
  let err = service::create_page(
    &worker,
    &create_input(
      "H3",
      PageType::Html,
      "{\"version\":3,\"html\":\"\",\"jsEnabled\":false,\"schemaVersion\":1}",
    ),
  )
  .await
  .expect_err("unknown key");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Unrecognized key: \"schemaVersion\""),
    "got {err:?}"
  );
  let err = service::create_page(
    &worker,
    &create_input("H4", PageType::Html, "<div>not json</div>"),
  )
  .await
  .expect_err("malformed html");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "HTML page content must be canonical JSON."),
    "got {err:?}"
  );

  // Rich: empty stored verbatim on create; invalid refused; empty
  // update refused with Bun's exact message.
  let rich = service::create_page(&worker, &create_input("R", PageType::Rich, ""))
    .await
    .expect("rich empty");
  assert_eq!(rich.content, "");
  let err = service::create_page(&worker, &create_input("R2", PageType::Rich, "<raw>"))
    .await
    .expect_err("invalid rich");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  let rich2 = service::create_page(
    &worker,
    &create_input("R3", PageType::Rich, &rich_doc("ok")),
  )
  .await
  .expect("rich ok");
  let err = service::update_page(&worker, &rich2.id, &update_input("", rich2.version), None)
    .await
    .expect_err("empty rich update");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Rich Note content cannot be empty."),
    "got {err:?}"
  );

  // Markdown: starter on empty create; over-length update names the limit.
  let md = service::create_page(&worker, &create_input("M", PageType::Markdown, ""))
    .await
    .expect("md starter");
  assert!(service::parse_markdown_page_content(&md.content)
    .expect("md parses")
    .starts_with("# Topic Title"));
  let too_long = service::serialize_markdown_content(&"x".repeat(100_001));
  let err = service::update_page(&worker, &md.id, &update_input(&too_long, md.version), None)
    .await
    .expect_err("over-length markdown");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m.contains("100,000 character limit")),
    "got {err:?}"
  );

  // Code / Render starters.
  let code = service::create_page(&worker, &create_input("C", PageType::Code, ""))
    .await
    .expect("code starter");
  let parsed_code = service::parse_code_content(&code.content).expect("code parses");
  assert_eq!(parsed_code.language, "plaintext");
  let render = service::create_page(&worker, &create_input("Rn", PageType::Render, ""))
    .await
    .expect("render starter");
  let parsed_render = service::parse_render_content(&render.content).expect("render parses");
  assert_eq!(parsed_render.language, "jsx");
  assert!(parsed_render.enabled);
  assert_eq!(parsed_render.mode, "component");

  // Diagram starter: v2 with the synthetic main block.
  let diagram = service::create_page(&worker, &create_input("D", PageType::Diagram, ""))
    .await
    .expect("diagram starter");
  let entries = extract_diagrams(&PageType::Diagram, &diagram.content).expect("extract starter");
  assert_eq!(entries.len(), 1);
  assert_eq!(entries[0].block_id.as_deref(), Some("main"));
  assert_eq!(entries[0].source, "graph TD\n    A[Start] --> B[End]");

  // File: empty means "not uploaded yet"; malformed refused.
  let file = service::create_page(&worker, &create_input("F", PageType::File, ""))
    .await
    .expect("file empty");
  assert_eq!(file.content, "");
  let err = service::create_page(&worker, &create_input("F2", PageType::File, "not json"))
    .await
    .expect_err("malformed file");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Document content must be canonical JSON."),
    "got {err:?}"
  );

  shutdown(worker).await;
}

// (18) Soft-delete promotion + restore through the service, incl.
// link index removal and recovery.
