use super::*;

#[test]
fn supports_pdf_only() {
  assert!(PdfParser.supports(DocumentFormat::Pdf));
  for format in [
    DocumentFormat::Docx,
    DocumentFormat::Odt,
    DocumentFormat::Txt,
    DocumentFormat::Epub,
  ] {
    assert!(!PdfParser.supports(format), "{format:?}");
  }
}

#[test]
fn error_mapping_uses_bun_boundary_codes() {
  // Encrypted PDF: Bun's pdf.js failure is extract_failed/malformed at
  // the boundary (password_protected is the CFB branch only).
  assert_eq!(
    map_error(pdf_oxide::Error::EncryptedPdf),
    DocumentParseError::malformed()
  );
  assert_eq!(
    map_error(pdf_oxide::Error::RecursionLimitExceeded(9)).refusal_detail(),
    Some(RefusalDetail::LimitExceeded)
  );
  assert_eq!(
    map_error(pdf_oxide::Error::InvalidXref),
    DocumentParseError::malformed()
  );
}

#[test]
fn encrypted_pdf_refuses_as_bun_does() {
  // Build a real AES-256 encrypted PDF with pdf_oxide's own writer and
  // confirm the adapter refuses it the way Bun's boundary does
  // (extract_failed/malformed — see module doc).
  let mut builder = pdf_oxide::writer::DocumentBuilder::new();
  builder
    .page(pdf_oxide::writer::PageSize::A4)
    .at(72.0, 700.0)
    .text("secret")
    .done();
  let bytes = builder.to_bytes_encrypted("user-pw", "owner-pw").unwrap();
  let opened = PdfDocument::from_bytes(bytes.clone()).unwrap();
  assert!(opened.is_encrypted(), "fixture really is encrypted");
  let err = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &ParseLimits::default())
    .unwrap_err();
  assert_eq!(err, DocumentParseError::malformed());
}

#[test]
fn writer_pdf_round_trips() {
  let mut builder = pdf_oxide::writer::DocumentBuilder::new();
  builder
    .page(pdf_oxide::writer::PageSize::A4)
    .at(72.0, 700.0)
    .text("hello pdf")
    .done();
  let bytes = builder.build().unwrap();
  let doc = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &ParseLimits::default())
    .unwrap();
  assert!(
    doc.markdown.as_deref().unwrap_or("").contains("hello pdf"),
    "markdown carries writer text: {:?}",
    doc.markdown
  );
}

fn codes(warnings: &[ExtractionWarning]) -> Vec<&str> {
  warnings.iter().map(|w| w.code.as_str()).collect()
}

#[test]
fn content_loss_categories_map_to_parts_not_read() {
  // OperatorCapExceeded (content stream truncated at the cap) and
  // GlyphDropped (a glyph produced no output) both mean a part of the
  // document could not be read.
  for category in [
    WarningCategory::OperatorCapExceeded,
    WarningCategory::GlyphDropped,
  ] {
    assert!(is_content_loss(category), "{category:?}");
    assert_eq!(
      codes(&pdf_warnings(0, 0, 0, is_content_loss(category))),
      vec!["parts_not_read"],
      "{category:?} must map to parts_not_read"
    );
  }
}

#[test]
fn no_text_layer_and_other_diagnostics_do_not_warn() {
  // NoTextLayer must NOT become empty_extraction: the production Bun path
  // never surfaces PDF_NO_TEXT_EXTRACTED (module doc, measured Round C on
  // blank, scanned and one-character PDFs: warnings []).
  for category in [
    WarningCategory::NoTextLayer,
    WarningCategory::SpecViolation,
    WarningCategory::ToUnicodeMissing,
    WarningCategory::XrefRecovery,
    WarningCategory::Type3Font,
    WarningCategory::EofPremature,
    WarningCategory::Encryption,
    WarningCategory::Font,
    WarningCategory::Layout,
    WarningCategory::ImageSuppressed,
  ] {
    assert!(!is_content_loss(category), "{category:?}");
    assert!(
      pdf_warnings(0, 0, 0, is_content_loss(category)).is_empty(),
      "{category:?} must not produce a warning"
    );
  }
}

#[test]
fn page_failures_map_to_parts_not_read() {
  // One failed page among successful ones is partial extraction, not a
  // silent success; the same holds for a failed Markdown conversion.
  assert_eq!(codes(&pdf_warnings(0, 1, 0, false)), vec!["parts_not_read"]);
  assert_eq!(codes(&pdf_warnings(0, 0, 1, false)), vec!["parts_not_read"]);
  assert_eq!(codes(&pdf_warnings(0, 2, 1, false)), vec!["parts_not_read"]);
}

#[test]
fn image_and_parts_warnings_keep_bun_order() {
  assert_eq!(
    codes(&pdf_warnings(1, 0, 0, false)),
    vec!["images_not_imported"]
  );
  assert_eq!(
    codes(&pdf_warnings(1, 1, 0, true)),
    vec!["images_not_imported", "parts_not_read"]
  );
  assert!(pdf_warnings(0, 0, 0, false).is_empty());
}

#[test]
fn all_pages_failed_only_when_every_page_failed() {
  assert!(all_pages_failed(3, 3));
  assert!(all_pages_failed(1, 1));
  assert!(!all_pages_failed(3, 2));
  assert!(!all_pages_failed(3, 0));
  // Zero pages is not "all failed": an empty document is not malformed.
  assert!(!all_pages_failed(0, 0));
}

#[test]
fn garbage_bytes_are_malformed_not_unsupported() {
  let err = PdfParser
    .extract(
      b"%PDF-1.7 garbage with no xref at all",
      DocumentFormat::Pdf,
      &ParseLimits::default(),
    )
    .unwrap_err();
  assert_eq!(err, DocumentParseError::malformed());
}

/// Hand-build a PDF from raw object bodies (1-indexed), with a correct
/// xref table, so a page object can be corrupted while the rest stays
/// structurally valid.
fn build_pdf(objects: &[String]) -> Vec<u8> {
  let mut out = String::from("%PDF-1.4\n");
  let mut offsets = Vec::new();
  for (index, body) in objects.iter().enumerate() {
    offsets.push(out.len());
    out.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, body));
  }
  let xref_at = out.len();
  out.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
  out.push_str("0000000000 65535 f \n");
  for offset in offsets {
    out.push_str(&format!("{offset:010} 00000 n \n"));
  }
  out.push_str(&format!(
    "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
    objects.len() + 1
  ));
  out.into_bytes()
}

fn page_stream(text: &str) -> String {
  let content = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET");
  format!(
    "<< /Length {} >>\nstream\n{}\nendstream",
    content.len(),
    content
  )
}

fn page_object(contents: u32) -> String {
  format!(
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
     /Resources << /Font << /F1 6 0 R >> >> /Contents {contents} 0 R >>"
  )
}

/// Three-page PDF whose third page object is `third_page`: a real page
/// when valid, `null` to make exactly that page unreadable.
fn three_page_pdf(third_page: &str) -> Vec<u8> {
  build_pdf(&[
    "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
    "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string(),
    page_object(7),
    page_object(8),
    third_page.to_string(),
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    page_stream("PAGE ONE"),
    page_stream("PAGE TWO"),
    page_stream("PAGE THREE"),
  ])
}

#[test]
fn hand_built_three_page_pdf_parses_cleanly() {
  let bytes = three_page_pdf(&page_object(9));
  let doc = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &ParseLimits::default())
    .expect("valid hand-built pdf");
  for token in ["PAGE ONE", "PAGE TWO", "PAGE THREE"] {
    assert!(doc.text.contains(token), "missing {token}: {}", doc.text);
  }
  assert!(doc.warnings.is_empty(), "{:?}", codes(&doc.warnings));
}

#[test]
fn one_unreadable_page_warns_parts_not_read() {
  // Page 3 is `null`: extract_text fails for it, pages 1-2 succeed.
  let bytes = three_page_pdf("null");
  let doc = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &ParseLimits::default())
    .expect("partial extraction is Ok");
  assert!(doc.text.contains("PAGE ONE"), "{}", doc.text);
  assert!(doc.text.contains("PAGE TWO"), "{}", doc.text);
  assert!(!doc.text.contains("PAGE THREE"), "{}", doc.text);
  // The failed page is not an image: Bun's extractImages sees no
  // attachment for a page it could not load (imageSkipped 0, measured),
  // so only parts_not_read is reported; failed_pages already tracks the
  // page failure. The corpus fixture `broken-page.pdf` pins the same
  // outcome end to end.
  assert_eq!(codes(&doc.warnings), vec!["parts_not_read"]);
}

#[test]
fn multi_page_search_text_is_capped_incrementally() {
  // Page text is fed through the flattener page by page; the cap applies
  // across the whole document with the same cross-page whitespace
  // semantics (the \x0c separator is JS whitespace).
  let bytes = three_page_pdf(&page_object(9));
  let limits = ParseLimits {
    max_text_source_chars: 10,
    ..Default::default()
  };
  let doc = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &limits)
    .expect("valid pdf");
  assert!(doc.truncated, "cap reached across pages");
  assert!(doc.text.encode_utf16().count() <= 10);
  assert!(doc.text.starts_with("PAGE ONE"), "{}", doc.text);
}

#[test]
fn text_only_wants_skip_markdown_and_images() {
  let bytes = three_page_pdf(&page_object(9));
  let doc = PdfParser
    .extract_with(
      &bytes,
      DocumentFormat::Pdf,
      &ParseLimits::default(),
      ExtractionWants::TEXT_ONLY,
    )
    .expect("valid pdf");
  assert_eq!(doc.markdown, None, "Markdown not rendered when discarded");
  assert!(doc.images.is_empty());
  for token in ["PAGE ONE", "PAGE TWO", "PAGE THREE"] {
    assert!(doc.text.contains(token), "missing {token}: {}", doc.text);
  }
}

#[test]
fn every_page_unreadable_is_malformed() {
  let mut objects = vec![
    "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
    "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string(),
  ];
  objects.extend(["null", "null", "null"].map(str::to_string));
  let bytes = build_pdf(&objects);
  let err = PdfParser
    .extract(&bytes, DocumentFormat::Pdf, &ParseLimits::default())
    .unwrap_err();
  assert_eq!(err, DocumentParseError::malformed());
}
