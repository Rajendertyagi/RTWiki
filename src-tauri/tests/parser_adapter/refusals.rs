use super::*;

#[test]
fn adversarial_and_truncated_inputs_refuse_as_bun_does() {
  for name in [
    "zip-bomb.docx",
    "bomb-entries.zip",
    "nested.zip",
    "plain.zip",
    "truncated.docx",
    // Round B: corrupt/truncated PDFs refuse malformed through the
    // pdf_oxide adapter, exactly as Bun's PDF parser refusal does.
    "truncated.pdf",
    "corrupt.pdf",
  ] {
    let err = parse(name).unwrap_err();
    assert_eq!(
      err,
      DocumentParseError::ExtractFailed {
        detail: RefusalDetail::Malformed
      },
      "{name} must refuse extract_failed/malformed like Bun"
    );
  }
}

#[test]
fn pdf_tex_odg_match_bun_dispositions() {
  let reference = reference();

  // Detection parity (Round A) retained; extraction dispositions are
  // Round B's: PDF via pdf_oxide, TEX via the RTWiki handler, ODG empty
  // extraction (conversion refuses downstream).
  let cases: &[(&str, DocumentFormat)] = &[
    ("sample.pdf", DocumentFormat::Pdf),
    ("sample.tex", DocumentFormat::Tex),
    ("sample.odg", DocumentFormat::Odg),
  ];
  for (name, format) in cases {
    let bytes = corpus_bytes(name);
    let mime = manifest_mime(name);
    let detected = detect_document(&bytes, Some(&mime), &ParseLimits::default()).unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container { format: *format },
      "{name} detection"
    );
  }

  // PDF: token-Dice vs Bun's Markdown (frontmatter stripped by the
  // normalisation, as for every container format), no images, no
  // warnings — Bun extracts none of either from this fixture.
  let expected = reference.get("sample.pdf").expect("reference row");
  let doc = parse("sample.pdf").expect("sample.pdf parses via pdf_oxide");
  let similarity = dice(
    &normalise_tokens(expected["markdown"].as_str().unwrap()),
    &normalise_tokens(doc.markdown.as_deref().expect("Rust markdown")),
  );
  eprintln!("sample.pdf: token-Dice vs Bun = {similarity:.3}");
  assert!(similarity >= 0.95, "sample.pdf similarity {similarity:.3}");
  assert_eq!(doc.images.len(), 0, "sample.pdf has no embedded images");
  assert!(
    doc.warnings.is_empty(),
    "sample.pdf warnings: {:?}",
    warning_codes(&doc)
  );
  assert!(
    doc.text.contains("SPIKE_TOKEN_PDF"),
    "search text carries the fixture token: {}",
    doc.text
  );

  // TEX: Bun extracts body text (markup stripped) — exact equality.
  let expected = reference.get("sample.tex").expect("reference row");
  let doc = parse("sample.tex").expect("sample.tex parses via the TEX handler");
  assert_eq!(
    doc.markdown.as_deref(),
    expected["markdown"].as_str(),
    "sample.tex markdown must equal Bun's exactly"
  );
  assert_eq!(
    doc.text,
    expected["searchText"].as_str().unwrap_or(""),
    "sample.tex search text must equal Bun's exactly"
  );

  // ODG: Bun parses the package but Markdown generation yields nothing.
  // Detection therefore succeeds (an attachment-only ingest stores it with
  // empty text) and only conversion refuses `markdown: None` downstream.
  let odg = parse("sample.odg").expect("sample.odg detection succeeds like Bun");
  assert_eq!(odg.text, "", "sample.odg has no search text");
  assert_eq!(odg.markdown, None, "sample.odg has no Markdown, like Bun");
  assert!(odg.warnings.is_empty());

  assert!(!AnydocParser.supports(DocumentFormat::Pdf));
  assert!(TextCsvParser.supports(DocumentFormat::Csv));
}
