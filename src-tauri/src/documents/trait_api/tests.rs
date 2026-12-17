use super::*;
use std::time::Duration;

#[test]
fn format_tables_match_the_bun_allowlist() {
  assert_eq!(DocumentFormat::ALL.len(), 29);
  for format in DocumentFormat::ALL {
    assert_eq!(DocumentFormat::from_ext(format.ext()), Some(format));
    assert_eq!(DocumentFormat::from_mime(format.mime()), Some(format));
  }
  assert_eq!(
    DocumentFormat::from_mime("text/plain;charset=utf-8"),
    Some(DocumentFormat::Txt)
  );
  assert_eq!(
    DocumentFormat::from_mime("Application/PDF"),
    Some(DocumentFormat::Pdf)
  );
  assert_eq!(DocumentFormat::from_mime("application/zip"), None);
  assert!(DocumentFormat::Txt.signatureless());
  assert!(!DocumentFormat::Tex.signatureless());
  assert!(DocumentFormat::Doc.is_legacy_office());
  assert!(!DocumentFormat::Docx.is_legacy_office());
}

#[test]
fn default_limits_are_the_bun_production_values() {
  let limits = ParseLimits::default();
  assert_eq!(limits.max_input_bytes, 100 * 1024 * 1024);
  assert_eq!(limits.max_uncompressed_bytes, 512 * 1024 * 1024);
  assert_eq!(limits.max_zip_entries, 10_000);
  assert_eq!(limits.max_table_cells, 1_000_000);
  assert_eq!(limits.max_text_source_chars, 100_000);
  assert_eq!(limits.deadline, Duration::from_millis(30_000));
}

#[test]
fn flatten_matches_bun_whitespace_and_cap_semantics() {
  let (text, truncated) = flatten_search_text("  a \n\t b  c ", 100);
  assert_eq!(text, "a b c");
  assert!(!truncated);
  // JS `\s` includes the BOM and excludes U+0085 NEL; Rust's
  // `char::is_whitespace` is the other way round, so the shared JS set
  // is what must be applied.
  assert_eq!(flatten_search_text("a\u{feff}b", 100).0, "a b");
  assert_eq!(flatten_search_text("\u{feff}a", 100).0, "a");
  assert_eq!(flatten_search_text("a\u{85}b", 100).0, "a\u{85}b");
  let (text, truncated) = flatten_search_text("abcdef", 3);
  assert_eq!(text, "abc");
  assert!(truncated);
  // Astral characters count as 2 UTF-16 units and are never split.
  let (text, truncated) = flatten_search_text("a\u{1F600}b", 2);
  assert_eq!(text, "a");
  assert!(truncated);
  let (text, truncated) = flatten_search_text("a\u{1F600}b", 3);
  assert_eq!(text, "a\u{1F600}");
  assert!(truncated);
}

#[test]
fn incremental_flattening_matches_one_shot_across_block_boundaries() {
  let blocks = ["word", "  more\n", "\t", "text", "\u{feff}", "end"];
  let joined = blocks.concat();
  let expected = flatten_search_text(&joined, 100);
  let mut flattener = SearchTextFlattener::new(100);
  for block in blocks {
    flattener.push_str(block);
  }
  assert_eq!(flattener.finish(), expected);

  // A whitespace run spanning two blocks still collapses to one space.
  let mut flattener = SearchTextFlattener::new(100);
  flattener.push_str("a\n");
  flattener.push_str("\nb");
  assert_eq!(flattener.finish().0, "a b");

  // Stops exactly at the cap and reports truncation.
  let mut flattener = SearchTextFlattener::new(3);
  assert!(flattener.push_str("abc"));
  assert!(!flattener.push_str("def"), "cap reached");
  assert_eq!(flattener.finish(), ("abc".to_string(), true));
}

#[test]
fn refusal_codes_are_buns_strings() {
  assert_eq!(DocumentParseError::Empty.rejection_reason(), "empty");
  assert_eq!(
    DocumentParseError::PasswordProtected.rejection_reason(),
    "password_protected"
  );
  assert_eq!(
    DocumentParseError::limit_exceeded().refusal_detail(),
    Some(RefusalDetail::LimitExceeded)
  );
  assert_eq!(RefusalDetail::Timeout.as_str(), "timeout");
}
