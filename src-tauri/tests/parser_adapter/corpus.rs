use super::*;

#[test]
fn round_c_coverage_fixtures_match_bun_dispositions() {
  let reference = reference();
  let similarity = |name: &str, doc: &rtwiki_lib::documents::trait_api::ExtractedDocument| {
    let expected = reference.get(name).expect("reference row");
    dice(
      &normalise_tokens(expected["markdown"].as_str().unwrap_or("")),
      &normalise_tokens(doc.markdown.as_deref().unwrap_or("")),
    )
  };

  // Multi-page PDF: every page's text survives, pages stay separated, and
  // the token content matches Bun exactly (Dice 1.000 measured).
  let doc = parse("multi-page.pdf").expect("multi-page pdf parses");
  for token in [
    "SPIKE_TOKEN_PDF_PAGE1",
    "SPIKE_TOKEN_PDF_PAGE2",
    "SPIKE_TOKEN_PDF_PAGE3",
  ] {
    assert!(
      doc.text.contains(token),
      "search text lost {token}: {}",
      doc.text
    );
  }
  assert!(
    doc
      .markdown
      .as_deref()
      .unwrap_or("")
      .matches("\n---\n")
      .count()
      >= 2,
    "page separators preserved: {:?}",
    doc.markdown
  );
  assert!(similarity("multi-page.pdf", &doc) >= 0.95);
  assert!(doc.images.is_empty() && doc.warnings.is_empty());

  // PDF with an embedded image and an image-only scanned page: both sides
  // extract exactly one PNG. Byte sizes differ by design (pdf_oxide returns
  // raw pixels re-encoded as PNG; Bun passes the original PNG through).
  for name in ["images.pdf", "scanned.pdf"] {
    let expected = reference.get(name).expect("reference row");
    assert_eq!(expected["imageCount"].as_u64(), Some(1), "{name} Bun");
    let doc = parse(name).unwrap_or_else(|e| panic!("{name} parses: {e:?}"));
    assert_eq!(doc.images.len(), 1, "{name}: one embedded image");
    assert_eq!(doc.images[0].mime_type, "image/png", "{name}");
    assert!(doc.warnings.is_empty(), "{name}: {:?}", warning_codes(&doc));
  }
  // Scanned/no-text page: Bun accepts it with empty text and no warning
  // (measured); Rust must not invent an empty_extraction warning.
  let scanned = parse("scanned.pdf").expect("scanned pdf parses");
  assert!(scanned.text.is_empty(), "no text layer");
  assert!(scanned.markdown.as_deref().unwrap_or("").is_empty());

  // Encrypted PDFs (RC4-40, AES-128, AES-256): Bun's production path was
  // measured to refuse all three as extract_failed/malformed.
  for name in [
    "encrypted-rc4-40.pdf",
    "encrypted-aes-128.pdf",
    "encrypted-aes-256.pdf",
  ] {
    let expected = reference.get(name).expect("reference row");
    assert_eq!(
      expected["reason"].as_str(),
      Some("extract_failed"),
      "{name} Bun"
    );
    assert_eq!(expected["detail"].as_str(), Some("malformed"), "{name} Bun");
    assert_eq!(
      parse(name).unwrap_err(),
      DocumentParseError::ExtractFailed {
        detail: RefusalDetail::Malformed
      },
      "{name} Rust must match Bun's measured refusal"
    );
  }

  // Macro-enabled OOXML: parsed as a normal document; Rust labels it docm
  // where Bun's parser reports docx (Bun does not carry the macro variant).
  let doc = parse("macro.docm").expect("docm parses");
  assert_eq!(doc.format, DocumentFormat::Docm);
  assert!(doc.text.contains("SPIKE_TOKEN_DOCM"));
  assert!(similarity("macro.docm", &doc) >= 0.95);
  assert!(doc.warnings.is_empty());

  // Multi-sheet formula workbook: every sheet and value present. Dice
  // 0.903 measured: Bun's tables carry an extra empty column and no sheet
  // headings; anydoc emits `## Sheet` headings. Cell content matches.
  let doc = parse("multi-sheet-formulas.xlsx").expect("xlsx parses");
  for token in ["value", "double", "Total", "SPIKE_TOKEN_XLSX_MULTISHEET"] {
    assert!(
      doc.text.to_lowercase().contains(&token.to_lowercase()),
      "search text lost {token}: {}",
      doc.text
    );
  }
  assert!(
    similarity("multi-sheet-formulas.xlsx", &doc) >= 0.85,
    "xlsx Dice dropped below the measured 0.903"
  );

  // DOCX comments + headers/footers: body text matches Bun exactly; both
  // sides leave comments and header/footer text out of the Markdown body.
  let doc = parse("comments-headers.docx").expect("docx parses");
  assert!(doc.text.contains("SPIKE_TOKEN_DOCX_BODY"));
  assert!(!doc
    .markdown
    .as_deref()
    .unwrap_or("")
    .contains("SPIKE_TOKEN_DOCX_HEADER"));
  assert!(similarity("comments-headers.docx", &doc) >= 0.95);

  // PPTX speaker notes: notes text is extracted by both sides (Bun renders
  // it as `> **Note:**`, anydoc as a plain blockquote).
  let doc = parse("speaker-notes.pptx").expect("pptx parses");
  assert!(doc.text.contains("SPIKE_TOKEN_PPTX_SPEAKER_NOTES"));
  assert!(similarity("speaker-notes.pptx", &doc) >= 0.90);
}

#[test]
fn zip_limits_refuse_pre_parse_under_small_overrides() {
  let parsers: Vec<Box<dyn DocumentParser>> = all_parsers();
  let refs: Vec<&dyn DocumentParser> = parsers.iter().map(|p| p.as_ref()).collect();

  // Decompressed-size bomb: 5 MiB declared, 1 MiB cap.
  let bytes = corpus_bytes("zip-bomb.docx");
  let limits = ParseLimits {
    max_uncompressed_bytes: 1024 * 1024,
    ..Default::default()
  };
  let err = parse_document(
    &bytes,
    Some(&manifest_mime("zip-bomb.docx")),
    &limits,
    &refs,
  )
  .unwrap_err();
  assert_eq!(err.refusal_detail(), Some(RefusalDetail::LimitExceeded));

  // Entry-count bomb: 1200 entries, cap of 10.
  let bytes = corpus_bytes("bomb-entries.zip");
  let limits = ParseLimits {
    max_zip_entries: 10,
    ..Default::default()
  };
  let err = parse_document(&bytes, Some("application/zip"), &limits, &refs).unwrap_err();
  assert_eq!(err.refusal_detail(), Some(RefusalDetail::LimitExceeded));

  // Input-size cap.
  let bytes = corpus_bytes("sample.docx");
  let limits = ParseLimits {
    max_input_bytes: 1024,
    ..Default::default()
  };
  let err =
    parse_document(&bytes, Some(&manifest_mime("sample.docx")), &limits, &refs).unwrap_err();
  assert_eq!(err.refusal_detail(), Some(RefusalDetail::LimitExceeded));
}
