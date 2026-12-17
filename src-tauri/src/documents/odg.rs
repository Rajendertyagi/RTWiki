//! ODG disposition (Phase 6 Round B, corrected in the post-migration audit).
//!
//! Bun's reference behaviour for ODG (`parser-corpus-reference.json`,
//! `sample.odg`): detection succeeds as a `document`, officeparser parses
//! the package, but Markdown generation yields nothing. Bun's *detector*
//! therefore succeeds (the bytes are stored with empty search text), and
//! only `documentToMarkdown` answers `conversion_failed`
//! (`document-to-markdown.ts:254`) when a page is created from it. The
//! audit found the Rust port had collapsed the two stages: detection ran
//! the parser eagerly and refused ODG storage outright (415/422). This
//! parser now returns the detection-stage result Bun produces (empty text,
//! `markdown: None`); the conversion stage refuses it downstream exactly
//! like an empty DOCX.
//!
//! No selected Rust parser covers ODG: anydoc 0.2.5 has no ODG format
//! (`Format` enum: Doc/Docx/Odt/Pdf/Ppt/Pptx/Rtf/Epub/Excel/Ods/Odp/Csv),
//! office_oxide covers Office only, and pdf_oxide is PDF-only. Writing a
//! graphics-text extractor to diverge from Bun's empty result would be
//! worse than parity, so this parser mirrors Bun's empty extraction.

use crate::documents::trait_api::{
  DocumentFormat, DocumentMetadata, DocumentParseError, DocumentParser, ExtractedDocument,
  ParseLimits,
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
    // Bun parity: the package parses but yields no Markdown. Detection
    // succeeds (so an attachment-only ingest stores the bytes), and the
    // page/convert and `/markdown` consumers refuse `markdown: None`.
    Ok(ExtractedDocument {
      format,
      text: String::new(),
      markdown: None,
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings: Vec::new(),
      truncated: false,
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn supports_odg_only_and_stores_while_refusing_conversion_like_bun() {
    assert!(OdgParser.supports(DocumentFormat::Odg));
    assert!(!OdgParser.supports(DocumentFormat::Odt));
    let document = OdgParser
      .extract(
        b"PK\x03\x04 bytes",
        DocumentFormat::Odg,
        &ParseLimits::default(),
      )
      .expect("ODG detection succeeds: Bun stores it");
    assert_eq!(document.text, "");
    assert_eq!(document.markdown, None);
    assert!(document.images.is_empty());
    assert!(document.warnings.is_empty());
    assert!(!document.truncated);
  }
}
