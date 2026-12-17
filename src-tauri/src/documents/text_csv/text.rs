//! `DocumentParser` implementations for plain text/Markdown/HTML/CSV and TEX.

use crate::documents::detect::decode_text;
use crate::documents::trait_api::{
  flatten_search_text, utf16_len, DocumentFormat, DocumentMetadata, DocumentParseError,
  DocumentParser, ExtractedDocument, ParseLimits,
};

use super::csv::csv_to_markdown;
use super::latex::{document_body, latex_to_text};

/// Parser for txt/md/html/csv. One parser, four formats: the handlers share
/// decoding and search-text flattening, and differ only in Markdown output.
pub struct TextCsvParser;

impl DocumentParser for TextCsvParser {
  fn parser_id(&self) -> &'static str {
    "text-csv"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    matches!(
      format,
      DocumentFormat::Txt
        | DocumentFormat::Md
        | DocumentFormat::Html
        | DocumentFormat::Csv
    )
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    // Borrows when the bytes already are valid UTF-8; only non-UTF-8
    // fallbacks allocate here.
    let raw_text = decode_text(bytes);
    let truncated = utf16_len(&raw_text) > limits.max_text_source_chars;
    let (text, _) = flatten_search_text(&raw_text, limits.max_text_source_chars);

    let (markdown, warnings) = if format == DocumentFormat::Csv {
      csv_to_markdown(&raw_text)
    } else {
      // Bun's text branch refuses whitespace-only content at conversion
      // (document-to-markdown.ts:200). CSV is exempt: ingest routes it
      // through csvToMarkdown directly, which yields a table (or the raw
      // text) without a trim check.
      if raw_text.trim().is_empty() {
        return Err(DocumentParseError::ConversionFailed);
      }
      // Move the decoded text into Markdown instead of cloning it. For a
      // borrowed input this is a single allocation; for an owned fallback
      // it is a move.
      (raw_text.into_owned(), Vec::new())
    };

    Ok(ExtractedDocument {
      format,
      text,
      markdown: Some(markdown),
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings,
      truncated,
    })
  }
}

/// RTWiki-owned LaTeX text handler (Phase 6 Round B).
///
/// Bun treats TEX as a structured document: detection hints officeparser
/// from the reported type (`document-detect.ts:476`), and officeparser
/// extracts the body text — markup stripped, `\begin{document}` content
/// only (`parser-corpus-reference.json`, `sample.tex`: Markdown is
/// `SPIKE_TOKEN_TEX LaTeX body text.`, not the raw source). No selected
/// Rust parser covers TEX (anydoc/office_oxide/pdf_oxide have no TEX
/// format), so this handler reproduces the observable extraction:
/// document-body isolation, comment stripping, command arguments kept
/// (`\textbf{x}` → `x`), commands and environments dropped, escapes
/// unescaped. It is deliberately a text extractor, not a LaTeX engine:
/// macros defined in the source are not expanded.
pub struct TexParser;

impl DocumentParser for TexParser {
  fn parser_id(&self) -> &'static str {
    "tex"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    format == DocumentFormat::Tex
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    if format != DocumentFormat::Tex {
      return Err(DocumentParseError::UnsupportedType);
    }
    let raw_text = decode_text(bytes);
    let markdown = latex_to_text(document_body(&raw_text)).trim().to_string();
    if markdown.is_empty() {
      return Err(DocumentParseError::ConversionFailed);
    }
    let (text, truncated) = flatten_search_text(&markdown, limits.max_text_source_chars);
    Ok(ExtractedDocument {
      format,
      text,
      markdown: Some(markdown),
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings: Vec::new(),
      truncated,
    })
  }
}
