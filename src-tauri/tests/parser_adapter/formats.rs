use super::*;

#[test]
fn signatureless_formats_match_bun_exactly() {
  let reference = reference();
  for name in ["sample.txt", "sample.md", "sample.html", "sample.csv"] {
    let expected = reference.get(name).expect("reference row");
    let doc = parse(name).unwrap_or_else(|e| panic!("{name} should parse: {e:?}"));
    assert_eq!(
      doc.markdown.as_deref(),
      expected["markdown"].as_str(),
      "{name} markdown must equal Bun's exactly"
    );
    assert_eq!(
      doc.text,
      expected["searchText"].as_str().unwrap_or(""),
      "{name} search text must equal Bun's exactly"
    );
    let expected_warnings: Vec<String> = expected["warnings"]
      .as_array()
      .map(|a| {
        a.iter()
          .filter_map(|w| w.as_str().map(str::to_string))
          .collect()
      })
      .unwrap_or_default();
    assert_eq!(warning_codes(&doc), expected_warnings, "{name} warnings");
  }
}

#[test]
fn container_formats_match_bun_within_similarity_and_exact_images() {
  let reference = reference();
  // (fixture, minimum token-Dice vs Bun markdown)
  let cases: &[(&str, f64)] = &[
    ("sample.docx", 0.95),
    ("sample.xlsx", 0.95),
    ("sample.pptx", 0.85),
    ("sample.odt", 0.95),
    ("sample.ods", 0.95),
    ("sample.odp", 0.95),
    ("sample.rtf", 0.95),
    ("sample.epub", 0.80),
  ];
  for (name, threshold) in cases {
    let expected = reference.get(*name).expect("reference row");
    let doc = parse(name).unwrap_or_else(|e| panic!("{name} should parse: {e:?}"));
    let expected_md = expected["markdown"].as_str().expect("Bun markdown");
    let actual_md = doc.markdown.as_deref().expect("Rust markdown");
    let similarity = dice(&normalise_tokens(expected_md), &normalise_tokens(actual_md));
    eprintln!("{name}: token-Dice vs Bun = {similarity:.3} (threshold {threshold})");
    assert!(
      similarity >= *threshold,
      "{name}: similarity {similarity:.3} below {threshold}"
    );
    let expected_images = expected["imageCount"].as_u64().unwrap_or(0) as usize;
    assert_eq!(
      doc.images.len(),
      expected_images,
      "{name}: embedded image count must match Bun"
    );
    assert!(
      doc.warnings.is_empty(),
      "{name}: Bun emits no warnings here, Rust emitted {:?}",
      warning_codes(&doc)
    );
  }
}

#[test]
fn encrypted_and_legacy_classification_matches_bun() {
  for name in ["encrypted.docx", "synthetic-encrypted.docx"] {
    assert_eq!(
      parse(name).unwrap_err(),
      DocumentParseError::PasswordProtected,
      "{name}"
    );
  }
  assert_eq!(
    parse("corrupt-cfb.doc").unwrap_err(),
    DocumentParseError::LegacyOffice
  );
  for (name, format) in [
    ("legacy.doc", DocumentFormat::Doc),
    ("legacy.xls", DocumentFormat::Xls),
    ("legacy.ppt", DocumentFormat::Ppt),
  ] {
    let doc = parse(name).unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert_eq!(doc.format, format, "{name}");
    assert_eq!(doc.markdown, None, "{name}: legacy has no Markdown");
    assert_eq!(doc.text, "", "{name}: legacy has no extracted text");
  }
}
