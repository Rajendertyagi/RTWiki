use super::*;

#[test]
fn warning_parity_matches_bun_on_every_corpus_file() {
  let reference = reference();
  // Every Bun-ok corpus row whose conversion succeeds must carry the
  // same warning codes in Rust. (All corpus warnings are empty today;
  // the assertion still pins parity if fixtures grow warning cases.)
  let mut checked = 0usize;
  for (name, expected) in &reference {
    if expected["ok"].as_bool() != Some(true) {
      continue;
    }
    if expected["conversion"].as_str() != Some("ok") {
      continue;
    }
    if name == "epub-missing-chapter.epub" {
      // Known difference: Bun warns parts_not_read; anydoc's skip is
      // log-only. Pinned by epub_missing_chapter_known_difference_*.
      continue;
    }
    if name == "broken-page.pdf" {
      // Known difference: Bun's pdf.js raises PAGE_LOAD_FAILED for the
      // unreadable page, which documentToMarkdown does not map to a
      // warning; Rust warns parts_not_read. Image parity holds (0/0: a
      // failed page is not an image). Pinned by
      // broken_page_pdf_known_difference_*.
      continue;
    }
    let doc = parse(name).unwrap_or_else(|e| panic!("{name} should parse: {e:?}"));
    let expected_warnings: Vec<String> = expected["warnings"]
      .as_array()
      .map(|a| {
        a.iter()
          .filter_map(|w| w.as_str().map(str::to_string))
          .collect()
      })
      .unwrap_or_default();
    assert_eq!(
      warning_codes(&doc),
      expected_warnings,
      "{name}: warning codes must match Bun"
    );
    checked += 1;
  }
  assert!(
    checked >= 10,
    "warning parity covered {checked} corpus files"
  );
}

#[test]
fn broken_page_pdf_known_difference_rust_warns_bun_does_not() {
  // KNOWN DIFFERENCE (Phase 6 amendment; owner approval required, as with
  // the epub case): page 3's object is null in an otherwise valid PDF, so
  // pdf_oxide fails only that page and Rust extracts pages 1-2 with a
  // parts_not_read warning. Bun/pdf.js raises PAGE_LOAD_FAILED, but
  // documentToMarkdown maps only CONTENT_PART_NOT_READ from
  // ast.warnings, so Bun's reference row carries no warning (measured).
  // Excluded from warning_parity_matches_bun_on_every_corpus_file.
  let doc = parse("broken-page.pdf").expect("pages 1-2 extract");
  assert!(doc.text.contains("PAGE ONE"), "{}", doc.text);
  assert!(doc.text.contains("PAGE TWO"), "{}", doc.text);
  assert!(!doc.text.contains("PAGE THREE"), "{}", doc.text);
  // Only the parts_not_read strictness differs. The failed page is not an
  // image: Bun's extractImages sees no attachment for a page it could not
  // load (imageSkipped 0 in the reference row), and the adapter no longer
  // counts it either, so image skip parity is 0/0.
  assert_eq!(warning_codes(&doc), vec!["parts_not_read"]);
}

#[test]
fn epub_missing_chapter_known_difference_no_parts_warning() {
  // KNOWN DIFFERENCE (Phase 6 sign-off; owner approval required — not
  // silently accepted): Bun warns `parts_not_read` here (officeparser
  // CONTENT_PART_NOT_READ for a spine chapter missing from the archive,
  // reference row `epub-missing-chapter.epub`). anydoc skips the missing
  // chapter log-only — its public API has no structured skip signal
  // (lib.rs: events go through the `log` facade, "not a stable API";
  // the document model has no warnings field) — so Rust extracts the
  // same present-chapter content warning-free. Content parity holds;
  // warning parity does not. Excluded from the warning-parity loop
  // above for exactly this reason.
  let doc = parse("epub-missing-chapter.epub").expect("anydoc extracts the present chapter");
  assert!(
    doc
      .markdown
      .as_deref()
      .unwrap_or("")
      .contains("SPIKE_TOKEN_EPUB"),
    "present chapter text extracted: {:?}",
    doc.markdown
  );
  assert_eq!(
    warning_codes(&doc),
    Vec::<String>::new(),
    "known difference: Bun emits parts_not_read for this fixture"
  );
}

#[test]
fn container_search_text_difference_is_recorded() {
  // Owner-accepted difference (2026-12-16): Bun's search text keeps table
  // pipes and `[Image:]` markers; the Rust adapter flattens to plain text.
  // Pinned here so a future change to either side is visible.
  let reference = reference();
  let expected = reference.get("sample.docx").expect("reference row");
  let bun_text = expected["searchText"].as_str().expect("Bun search text");
  assert!(bun_text.contains("[Image: image1.png]"), "{bun_text}");
  assert!(bun_text.contains('|'), "{bun_text}");
  let doc = parse("sample.docx").expect("sample.docx parses");
  assert!(
    !doc.text.contains("[Image:"),
    "Rust flattens image markers: {}",
    doc.text
  );
  assert!(
    !doc.text.contains('|'),
    "Rust flattens table pipes: {}",
    doc.text
  );
}
