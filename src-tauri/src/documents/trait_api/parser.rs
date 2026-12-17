//! The parser trait and detect + extract dispatch.

use crate::core::config;

use super::error::DocumentParseError;
use super::format::DocumentFormat;
use super::limits::ParseLimits;
use super::types::{DocumentMetadata, ExtractedDocument, ExtractionWarning};

/// What the consumer will actually use from an extraction. Attachment-only
/// ingests discard Markdown and images, so adapters may skip producing them
/// (and the warnings that work raises) without changing the outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractionWants {
  pub markdown: bool,
  pub images: bool,
}

impl ExtractionWants {
  /// Everything wanted: the page/conversion and Markdown-route behaviour.
  pub const ALL: ExtractionWants = ExtractionWants {
    markdown: true,
    images: true,
  };

  /// Search text only: an attachment-only ingest stores the flattened text
  /// and nothing else.
  pub const TEXT_ONLY: ExtractionWants = ExtractionWants {
    markdown: false,
    images: false,
  };
}

impl Default for ExtractionWants {
  fn default() -> Self {
    ExtractionWants::ALL
  }
}

/// A pluggable document extractor behind the RTWiki boundary. Implementations
/// are data-only by construction: they receive bytes in memory and return
/// text; nothing is extracted to disk and no document content executes.
pub trait DocumentParser: Send + Sync {
  fn parser_id(&self) -> &'static str;
  fn supports(&self, format: DocumentFormat) -> bool;
  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError>;

  /// Like [`DocumentParser::extract`], but tells the adapter which parts of
  /// the result the consumer will use. The default ignores the hint;
  /// adapters whose Markdown or image work is expensive override it.
  fn extract_with(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    let _ = wants;
    self.extract(bytes, format, limits)
  }
}

/// Detect + extract one upload through the registered parsers. This is the
/// Round A equivalent of Bun's `detectDocumentUpload` +
/// `documentToMarkdown` composition, minus routing/storage (Phase 7).
///
/// Legacy CFB documents return `Ok` with `markdown: None` and empty text —
/// Bun's `legacy-document` outcome (stored view-only; conversion refused by
/// the caller when Markdown is needed).
pub fn parse_document(
  bytes: &[u8],
  reported_type: Option<&str>,
  limits: &ParseLimits,
  parsers: &[&dyn DocumentParser],
) -> Result<ExtractedDocument, DocumentParseError> {
  use crate::documents::detect::{detect_document, DetectedDocument};

  if bytes.is_empty() {
    return Err(DocumentParseError::Empty);
  }
  if bytes.len() as u64 > limits.max_input_bytes {
    return Err(DocumentParseError::limit_exceeded());
  }

  let detected = detect_document(bytes, reported_type, limits)?;
  match detected {
    DetectedDocument::LegacyDocument { format } => Ok(ExtractedDocument {
      format,
      text: String::new(),
      markdown: None,
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings: Vec::new(),
      truncated: false,
    }),
    DetectedDocument::Container { format } | DetectedDocument::SignaturelessText { format, .. } => {
      let parser = parsers.iter().find(|p| p.supports(format)).ok_or_else(|| {
        DocumentParseError::UnsupportedParser {
          parser_id: format.ext().to_string(),
        }
      })?;
      let mut extracted = parser.extract(bytes, format, limits).map_err(|err| {
        // Bun quirk, preserved deliberately: RTF and TEX have no container
        // magic `looksLikeAContainer` recognises (document-detect.ts:147-152),
        // so a failed parse falls through to the signature-less branch and
        // answers unsupported_type (detect-upload.ts:198-205), never
        // extract_failed. Mirrored here so refusal codes stay identical.
        if matches!(format, DocumentFormat::Rtf | DocumentFormat::Tex)
          && matches!(err, DocumentParseError::ExtractFailed { .. })
        {
          DocumentParseError::UnsupportedType
        } else {
          err
        }
      })?;
      // Advisory size warning for container documents (ingest-file.ts:361-369).
      if !format.signatureless()
        && config::exceeds_document_size_warning(
          bytes.len() as u64,
          config::DOCUMENT_SIZE_WARNING_BYTES,
        )
        && !extracted
          .warnings
          .iter()
          .any(|w| w.code == "document_size_warning")
      {
        extracted
          .warnings
          .push(ExtractionWarning::document_size_warning());
      }
      Ok(extracted)
    }
  }
}
