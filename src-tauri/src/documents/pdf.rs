//! pdf_oxide adapter (Phase 6 Round B selection).
//!
//! Selected by the frozen-corpus evaluation (`spikes/parser-phase6/`):
//! pdf_oxide 0.3.78 led PDF on token-Dice similarity to the Bun
//! `officeparser` reference (1.000 on `sample.pdf` via `extract_all_text`;
//! anydoc fails a text PDF as "needs OCR"). Its licence closure was walked
//! in Round A (no MPL-2.0/GPL) and is re-verified against the production
//! lock in the Phase 6 results block.
//!
//! Bun's PDF path is `ast.to('md')` over officeparser's pdf.js AST
//! (`document-to-markdown.ts:195-280`): Markdown body, flattened search
//! text, embedded images from `ast.attachments`, and warnings mapped from
//! generation messages (image issues → `images_not_imported`) plus the
//! parse-time `CONTENT_PART_NOT_READ` → `parts_not_read`. This adapter
//! mirrors that contract from pdf_oxide's surface:
//!
//! - Markdown: per-page `to_markdown` joined with `\n---\n\n` (the same
//!   separator `to_markdown_all` uses), falling back to the plain text
//!   when Markdown conversion yields nothing but text exists.
//! - Search text: per-page `extract_text` flattened exactly as Bun's
//!   `readText` does (whitespace collapse + 100k UTF-16 cap, in
//!   `trait_api::flatten_search_text`).
//! - Images: `extract_images` per page. JPEG data passes through as the
//!   original embedded bytes (`image/jpeg`); raw pixels are PNG-encoded
//!   (`image/png`). Per-image conversion failures count as skipped →
//!   `images_not_imported`, mirroring Bun's `extractImages` skip
//!   accounting. A failed page is not an image and is not counted: Bun
//!   reports `imageSkipped` 0 for a page pdf.js cannot load (measured on
//!   `broken-page.pdf`), and the page failure is already reported through
//!   `parts_not_read`.
//! - Warnings: `OperatorCapExceeded`/`GlyphDropped` (content truncated or
//!   dropped) → `parts_not_read`; per-page extraction failures also raise
//!   `parts_not_read`. That is deliberately stricter than Bun for a page
//!   pdf.js cannot load: pdf.js raises `PAGE_LOAD_FAILED`, which the
//!   production path does not map to a warning (measured on
//!   `broken-page.pdf`, a recorded corpus known difference), so Rust warns
//!   where Bun is silent rather than losing the page silently.
//!   `NoTextLayer` deliberately does NOT
//!   become `empty_extraction`: the production Bun path never surfaces
//!   `PDF_NO_TEXT_EXTRACTED` (it is a parse-time `ast.warnings` entry,
//!   and `document-to-markdown.ts` reads only `CONTENT_PART_NOT_READ`
//!   from there) — measured on blank, scanned and one-character PDFs in
//!   Round C, all `warnings: []`.
//!
//! Refusals: every pdf_oxide error maps onto Bun's boundary codes —
//! corrupt/truncated PDFs are `extract_failed`/`malformed`, exactly as
//! Bun's `tryParseContainer` refusal (`document-detect.ts:312-313`).
//! An encrypted PDF that pdf_oxide cannot authenticate (it auto-tries
//! the empty password at open, as pdf.js does) is likewise
//! `extract_failed`/`malformed`: Bun's `password_protected` code exists
//! only for the CFB/OOXML branch (`detect-upload.ts:170-176`), and a
//! pdf.js password failure surfaces at Bun's boundary as a malformed
//! refusal. **Measured in Round C** on the corpus's RC4-40, AES-128 and
//! AES-256 encrypted PDFs through the production Bun path: all three
//! answer `extract_failed`/`malformed`, so this mapping is evidence, not
//! inference. `RecursionLimitExceeded` maps to `limit_exceeded`.
//!
//! Metadata: pdf_oxide 0.3.78 exposes only the Info `/Producer` and
//! `/Creator` strings publicly (`document_producer`/`document_creator`);
//! Title/Author/Subject have no public accessor, so `metadata` stays
//! empty — the same boundary state as the anydoc adapter (see the
//! Phase 6 results block's frontmatter note).
//!
//! Limits: input size is enforced before this adapter runs
//! (`parse_document` + detection); the hard deadline is the worker
//! process kill (`worker.rs`). pdf_oxide clones the input bytes
//! internally (`from_bytes` retains `source_bytes`) — recorded in the
//! plan §3.3 memory note; the worker boundary contains it.

use crate::documents::trait_api::{
  flatten_search_text, DocumentFormat, DocumentMetadata, DocumentParseError, DocumentParser,
  ExtractedDocument, ExtractedImage, ExtractionWarning, ParseLimits, RefusalDetail,
};
use pdf_oxide::converters::ConversionOptions;
use pdf_oxide::extractors::{ImageData, WarningCategory};
use pdf_oxide::PdfDocument;

pub struct PdfParser;

/// True when a structured pdf_oxide diagnostic means content was
/// truncated or dropped: `OperatorCapExceeded` (the content stream hit the
/// operator cap) or `GlyphDropped` (a glyph produced no output). These are
/// the diagnostics that map to Bun's `parts_not_read`. Every other
/// category maps to no warning; `NoTextLayer` in particular is
/// deliberately excluded (see the module doc: the production Bun path
/// never surfaces `PDF_NO_TEXT_EXTRACTED`).
fn is_content_loss(category: WarningCategory) -> bool {
  matches!(
    category,
    WarningCategory::OperatorCapExceeded | WarningCategory::GlyphDropped
  )
}

/// Warning codes for one PDF extraction, in Bun's `documentToMarkdown`
/// order: image issues first, then parts not read.
fn pdf_warnings(
  skipped_images: usize,
  failed_pages: usize,
  failed_markdown_pages: usize,
  saw_content_loss: bool,
) -> Vec<ExtractionWarning> {
  let mut warnings = Vec::new();
  if skipped_images > 0 {
    warnings.push(ExtractionWarning::images_not_imported());
  }
  if failed_pages > 0 || failed_markdown_pages > 0 || saw_content_loss {
    warnings.push(ExtractionWarning::parts_not_read());
  }
  warnings
}

/// Every page failed to extract: structurally unreadable, not a scanned
/// PDF (scanned pages extract as `Ok("")`).
fn all_pages_failed(page_count: usize, failed_pages: usize) -> bool {
  page_count > 0 && failed_pages == page_count
}

fn map_error(err: pdf_oxide::Error) -> DocumentParseError {
  match err {
    // Bun boundary parity: a pdf.js password failure is a malformed
    // refusal, not the CFB branch's password_protected (see module doc).
    pdf_oxide::Error::EncryptedPdf => DocumentParseError::malformed(),
    pdf_oxide::Error::RecursionLimitExceeded(_) => DocumentParseError::ExtractFailed {
      detail: RefusalDetail::LimitExceeded,
    },
    _ => DocumentParseError::malformed(),
  }
}

impl DocumentParser for PdfParser {
  fn parser_id(&self) -> &'static str {
    "pdf-oxide"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    format == DocumentFormat::Pdf
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    if format != DocumentFormat::Pdf {
      return Err(DocumentParseError::UnsupportedType);
    }

    let document = PdfDocument::from_bytes(bytes.to_vec()).map_err(map_error)?;

    // Encrypted and not authenticated (pdf_oxide auto-tries the empty
    // password at open, mirroring pdf.js): refuse as Bun does.
    if document.is_encrypted() && !document.is_authenticated() {
      return Err(DocumentParseError::malformed());
    }

    let page_count = document.page_count().map_err(map_error)?;

    // Plain text per page, tracking failures so partial extraction warns
    // instead of passing silently (plan §4.5). `extract_all_text` swallows
    // per-page errors into the log; the per-page loop keeps the signal.
    let mut raw_text = String::new();
    let mut failed_pages = 0usize;
    for page in 0..page_count {
      if page > 0 {
        raw_text.push('\x0c');
      }
      match document.extract_text(page) {
        Ok(text) => raw_text.push_str(&text),
        Err(_) => failed_pages += 1,
      }
    }
    if all_pages_failed(page_count, failed_pages) {
      return Err(DocumentParseError::malformed());
    }

    // Markdown per page (same join `to_markdown_all` performs), tracking
    // failures the same way.
    let options = ConversionOptions::default();
    let mut markdown = String::new();
    let mut failed_markdown_pages = 0usize;
    for page in 0..page_count {
      if page > 0 {
        markdown.push_str("\n---\n\n");
      }
      match document.to_markdown(page, &options) {
        Ok(page_markdown) => markdown.push_str(&page_markdown),
        Err(_) => failed_markdown_pages += 1,
      }
    }

    // Structured diagnostics raised during the calls above.
    let structured = document.take_structured_warnings();
    let saw_content_loss = structured.iter().any(|w| is_content_loss(w.category));

    // Embedded images, page by page. JPEG passes through as the original
    // embedded bytes; raw pixels are PNG-encoded. A per-image conversion
    // failure is counted as skipped, exactly as Bun's extractImages does.
    // A failed page is not an image: Bun reports imageSkipped 0 for a page
    // pdf.js cannot load (measured), and failed_pages already reports it.
    let mut images: Vec<ExtractedImage> = Vec::new();
    let mut skipped_images = 0usize;
    for page in 0..page_count {
      let page_images = match document.extract_images(page) {
        Ok(images) => images,
        Err(_) => continue,
      };
      for (index, image) in page_images.iter().enumerate() {
        let converted = match image.data() {
          ImageData::Jpeg(data) if !data.is_empty() => {
            Some((data.clone(), "image/jpeg", "jpg"))
          }
          ImageData::Jpeg(_) => None,
          ImageData::Raw { .. } => match image.to_png_bytes() {
            Ok(bytes) if !bytes.is_empty() => Some((bytes, "image/png", "png")),
            _ => None,
          },
        };
        match converted {
          Some((bytes, mime_type, ext)) => images.push(ExtractedImage {
            name: format!("pdf-page{}-image{}.{}", page + 1, index + 1, ext),
            mime_type: mime_type.to_string(),
            bytes,
            alt_text: None,
          }),
          None => skipped_images += 1,
        }
      }
    }

    let (text, truncated) = flatten_search_text(&raw_text, limits.max_text_source_chars);

    // Bun's converter refuses an empty Markdown value
    // (document-to-markdown.ts:254), but its PDF Markdown is never empty:
    // the frontmatter block always precedes the body (measured Round C on a
    // blank page: `---\n...\n---\n\n---`). Rust carries no frontmatter, so a
    // no-text PDF yields empty Markdown; mirror the observable outcome (Ok,
    // no warning) rather than inventing a refusal Bun does not make.
    let markdown = if markdown.trim().is_empty() && !raw_text.trim().is_empty() {
      raw_text.replace('\x0c', "\n\n")
    } else {
      markdown
    };

    // `empty_extraction` is not emitted: the production Bun path never
    // surfaces PDF_NO_TEXT_EXTRACTED (see the module doc, measured Round C).
    let warnings = pdf_warnings(
      skipped_images,
      failed_pages,
      failed_markdown_pages,
      saw_content_loss,
    );

    Ok(ExtractedDocument {
      format,
      text,
      markdown: Some(markdown),
      metadata: DocumentMetadata::default(),
      images,
      warnings,
      truncated,
    })
  }
}

#[cfg(test)]
mod tests {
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
    format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content)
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
}
