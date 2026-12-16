//! ODG disposition (Phase 6 Round B).
//!
//! Bun's reference behaviour for ODG (`parser-corpus-reference.json`,
//! `sample.odg`): detection succeeds as a `document`, officeparser parses
//! the package, but Markdown generation yields nothing —
//! `documentToMarkdown` therefore answers `conversion_failed`
//! (`document-to-markdown.ts:254`), with empty search text and no
//! warnings. The corpus ODG carries drawing text in `office:text`, which
//! officeparser's graphics reader does not surface as Markdown.
//!
//! No selected Rust parser covers ODG: anydoc 0.2.5 has no ODG format
//! (`Format` enum: Doc/Docx/Odt/Pdf/Ppt/Pptx/Rtf/Epub/Excel/Ods/Odp/Csv),
//! office_oxide covers Office only, and pdf_oxide is PDF-only. Writing a
//! graphics-text extractor to diverge from Bun's empty result would be
//! worse than parity, so this parser refuses conversion identically.
//! Storage routing (the attachment route keeps the bytes with empty
//! search text, as Bun's `inspectDocumentUpload` does) is Phase 7's
//! concern and keys off detection, which already classifies ODG.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, DocumentParser, ExtractedDocument, ParseLimits,
};

pub struct OdgParser;

impl DocumentParser for OdgParser {
  fn parser_id(&self) -> &'static str {
    "odg"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    format == DocumentFormat::Odg
  }

  fn extract(
    &self,
    _bytes: &[u8],
    format: DocumentFormat,
    _limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    if format != DocumentFormat::Odg {
      return Err(DocumentParseError::UnsupportedType);
    }
    // Bun parity: ODG parses but yields no Markdown (see module doc).
    Err(DocumentParseError::ConversionFailed)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn supports_odg_only_and_refuses_conversion_like_bun() {
    assert!(OdgParser.supports(DocumentFormat::Odg));
    assert!(!OdgParser.supports(DocumentFormat::Odt));
    assert_eq!(
      OdgParser
        .extract(b"PK\x03\x04 bytes", DocumentFormat::Odg, &ParseLimits::default())
        .unwrap_err(),
      DocumentParseError::ConversionFailed
    );
  }
}
