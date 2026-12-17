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
//!   `readText` does (whitespace collapse + 100k UTF-16 cap). The
//!   flattener is incremental: it stops at the cap instead of building the
//!   whole text first (see the Phase 6 audit).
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
//! One page loop does all three jobs (text, Markdown, images) so a
//! document is walked once, and `extract_with` carries the consumer's
//! [`ExtractionWants`]: an attachment-only ingest discards Markdown and
//! images, so that work (and its warnings) is skipped.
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
  DocumentFormat, DocumentMetadata, DocumentParseError, DocumentParser, ExtractedDocument,
  ExtractedImage, ExtractionWants, ExtractionWarning, ParseLimits, RefusalDetail,
  SearchTextFlattener,
};
use pdf_oxide::converters::ConversionOptions;
use pdf_oxide::extractors::{ImageData, PdfImage, WarningCategory};
use pdf_oxide::PdfDocument;

pub struct PdfParser;

/// Per-image ceiling before a raw image is PNG-encoded (and after encoding,
/// for both formats). An image over it is counted as skipped
/// (`images_not_imported`) instead of failing the whole import, and it keeps
/// one hostile image from blowing the worker response cap. The pixel ceiling
/// is the app-wide `PROVISIONAL_MAX_IMAGE_PIXELS`, defined once in config.
const MAX_EXTRACTED_IMAGE_BYTES: usize = 16 * 1024 * 1024;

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

/// Converts one embedded image under the per-image caps. `None` means
/// skipped: oversized dimensions/bytes, empty data, or a failed encode.
fn convert_image(image: &PdfImage) -> Option<(Vec<u8>, &'static str, &'static str)> {
  let pixels = u64::from(image.width()) * u64::from(image.height());
  if pixels > crate::core::config::PROVISIONAL_MAX_IMAGE_PIXELS {
    return None;
  }
  match image.data() {
    ImageData::Jpeg(data) if !data.is_empty() => {
      if data.len() > MAX_EXTRACTED_IMAGE_BYTES {
        return None;
      }
      Some((data.clone(), "image/jpeg", "jpg"))
    }
    ImageData::Jpeg(_) => None,
    ImageData::Raw { pixels: raw, .. } => {
      if raw.len() > MAX_EXTRACTED_IMAGE_BYTES {
        return None;
      }
      match image.to_png_bytes() {
        Ok(bytes) if !bytes.is_empty() && bytes.len() <= MAX_EXTRACTED_IMAGE_BYTES => {
          Some((bytes, "image/png", "png"))
        }
        _ => None,
      }
    }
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
    self.extract_with(bytes, format, limits, ExtractionWants::ALL)
  }

  fn extract_with(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
    wants: ExtractionWants,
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
    let options = ConversionOptions::default();

    // One page loop: search text (always), Markdown and images (only when
    // the consumer wants them). `extract_all_text` swallows per-page errors
    // into the log; the per-page loop keeps the signal.
    let mut text = SearchTextFlattener::new(limits.max_text_source_chars);
    let mut markdown = String::new();
    // The raw-text fallback for empty Markdown can only ever trigger before
    // the first page separator or the first non-blank Markdown page; keep
    // the candidate only while it is still possible instead of retaining
    // the whole text.
    let mut fallback_raw = String::new();
    let mut fallback_possible = wants.markdown;
    let mut failed_pages = 0usize;
    let mut failed_markdown_pages = 0usize;
    let mut images: Vec<ExtractedImage> = Vec::new();
    let mut skipped_images = 0usize;

    for page in 0..page_count {
      if page > 0 {
        text.push_str("\x0c");
        if wants.markdown {
          markdown.push_str("\n---\n\n");
          // The separator alone makes the joined Markdown non-empty, so
          // the fallback can no longer trigger.
          fallback_possible = false;
        }
      }
      match document.extract_text(page) {
        Ok(page_text) => {
          text.push_str(&page_text);
          if fallback_possible {
            fallback_raw.push_str(&page_text);
          }
        }
        Err(_) => failed_pages += 1,
      }
      if wants.markdown {
        match document.to_markdown(page, &options) {
          Ok(page_markdown) => {
            if !page_markdown.trim().is_empty() {
              fallback_possible = false;
            }
            markdown.push_str(&page_markdown);
          }
          Err(_) => failed_markdown_pages += 1,
        }
      }
      if wants.images {
        // A failed page is not an image: Bun reports imageSkipped 0 for a
        // page pdf.js cannot load (measured), and failed_pages already
        // reports it.
        if let Ok(page_images) = document.extract_images(page) {
          for (index, image) in page_images.iter().enumerate() {
            match convert_image(image) {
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
      }
    }

    if all_pages_failed(page_count, failed_pages) {
      return Err(DocumentParseError::malformed());
    }

    // Structured diagnostics raised during the calls above, drained once
    // after every loop so image-time diagnostics are not lost.
    let structured = document.take_structured_warnings();
    let saw_content_loss = structured.iter().any(|w| is_content_loss(w.category));

    let (text, truncated) = text.finish();

    // Bun's converter refuses an empty Markdown value
    // (document-to-markdown.ts:254), but its PDF Markdown is never empty:
    // the frontmatter block always precedes the body (measured Round C on a
    // blank page: `---\n...\n---\n\n---`). Rust carries no frontmatter, so a
    // no-text PDF yields empty Markdown; mirror the observable outcome (Ok,
    // no warning) rather than inventing a refusal Bun does not make.
    let markdown = if !wants.markdown {
      None
    } else if markdown.trim().is_empty() && !fallback_raw.trim().is_empty() {
      Some(fallback_raw.replace('\x0c', "\n\n"))
    } else {
      Some(markdown)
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
      markdown,
      metadata: DocumentMetadata::default(),
      images,
      warnings,
      truncated,
    })
  }
}

#[cfg(test)]
mod tests;
