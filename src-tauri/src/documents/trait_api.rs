//! RTWiki-owned document parser boundary (plan §6.2, adjusted to the Bun
//! ingest contract).
//!
//! No third-party AST crosses this boundary: adapters convert library output
//! into [`ExtractedDocument`] (Markdown + flattened search text + images +
//! warnings carrying Bun's stable codes). Refusals are typed
//! [`DocumentParseError`]s whose `rejection_reason()` / `refusal_detail()`
//! return Bun's exact strings (`src/server/ingest/detect-upload.ts`,
//! `src/server/attachments/document-detect.ts`).
//!
//! Deviation from the plan sketch: `extract` also takes the detected
//! [`DocumentFormat`]. Byte-first detection (`detect.rs`) is authoritative
//! and lives in exactly one place, mirroring Bun's `detect-upload.ts`
//! principle — adapters must not re-detect.

use crate::core::config;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

// ---------------------------------------------------------------------------
// DocumentFormat — port of ACCEPTED_DOCUMENT_FORMATS
// (src/shared/attachments/document-formats.ts:77-185)
// ---------------------------------------------------------------------------

/// A document format RTWiki accepts. Serializes as its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentFormat {
  Pdf,
  Docx,
  Docm,
  Dotx,
  Dotm,
  Pptx,
  Pptm,
  Potx,
  Potm,
  Ppsx,
  Ppsm,
  Xlsx,
  Xlsm,
  Xltx,
  Xltm,
  Doc,
  Xls,
  Ppt,
  Odt,
  Odp,
  Ods,
  Odg,
  Rtf,
  Epub,
  Tex,
  Txt,
  Md,
  Html,
  Csv,
}

impl DocumentFormat {
  /// Every accepted format, in allowlist order.
  pub const ALL: [DocumentFormat; 29] = [
    DocumentFormat::Pdf,
    DocumentFormat::Docx,
    DocumentFormat::Docm,
    DocumentFormat::Dotx,
    DocumentFormat::Dotm,
    DocumentFormat::Pptx,
    DocumentFormat::Pptm,
    DocumentFormat::Potx,
    DocumentFormat::Potm,
    DocumentFormat::Ppsx,
    DocumentFormat::Ppsm,
    DocumentFormat::Xlsx,
    DocumentFormat::Xlsm,
    DocumentFormat::Xltx,
    DocumentFormat::Xltm,
    DocumentFormat::Doc,
    DocumentFormat::Xls,
    DocumentFormat::Ppt,
    DocumentFormat::Odt,
    DocumentFormat::Odp,
    DocumentFormat::Ods,
    DocumentFormat::Odg,
    DocumentFormat::Rtf,
    DocumentFormat::Epub,
    DocumentFormat::Tex,
    DocumentFormat::Txt,
    DocumentFormat::Md,
    DocumentFormat::Html,
    DocumentFormat::Csv,
  ];

  /// The extension used when offering the file for download.
  pub fn ext(&self) -> &'static str {
    match self {
      DocumentFormat::Pdf => "pdf",
      DocumentFormat::Docx => "docx",
      DocumentFormat::Docm => "docm",
      DocumentFormat::Dotx => "dotx",
      DocumentFormat::Dotm => "dotm",
      DocumentFormat::Pptx => "pptx",
      DocumentFormat::Pptm => "pptm",
      DocumentFormat::Potx => "potx",
      DocumentFormat::Potm => "potm",
      DocumentFormat::Ppsx => "ppsx",
      DocumentFormat::Ppsm => "ppsm",
      DocumentFormat::Xlsx => "xlsx",
      DocumentFormat::Xlsm => "xlsm",
      DocumentFormat::Xltx => "xltx",
      DocumentFormat::Xltm => "xltm",
      DocumentFormat::Doc => "doc",
      DocumentFormat::Xls => "xls",
      DocumentFormat::Ppt => "ppt",
      DocumentFormat::Odt => "odt",
      DocumentFormat::Odp => "odp",
      DocumentFormat::Ods => "ods",
      DocumentFormat::Odg => "odg",
      DocumentFormat::Rtf => "rtf",
      DocumentFormat::Epub => "epub",
      DocumentFormat::Tex => "tex",
      DocumentFormat::Txt => "txt",
      DocumentFormat::Md => "md",
      DocumentFormat::Html => "html",
      DocumentFormat::Csv => "csv",
    }
  }

  /// The only MIME type recorded and served for this format.
  pub fn mime(&self) -> &'static str {
    match self {
      DocumentFormat::Pdf => "application/pdf",
      DocumentFormat::Docx => {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
      }
      DocumentFormat::Docm => "application/vnd.ms-word.document.macroEnabled.12",
      DocumentFormat::Dotx => {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
      }
      DocumentFormat::Dotm => "application/vnd.ms-word.template.macroEnabled.12",
      DocumentFormat::Pptx => {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
      }
      DocumentFormat::Pptm => "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
      DocumentFormat::Potx => {
        "application/vnd.openxmlformats-officedocument.presentationml.template"
      }
      DocumentFormat::Potm => "application/vnd.ms-powerpoint.template.macroEnabled.12",
      DocumentFormat::Ppsx => {
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow"
      }
      DocumentFormat::Ppsm => "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
      DocumentFormat::Xlsx => {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
      }
      DocumentFormat::Xlsm => "application/vnd.ms-excel.sheet.macroEnabled.12",
      DocumentFormat::Xltx => {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
      }
      DocumentFormat::Xltm => "application/vnd.ms-excel.template.macroEnabled.12",
      DocumentFormat::Doc => "application/msword",
      DocumentFormat::Xls => "application/vnd.ms-excel",
      DocumentFormat::Ppt => "application/vnd.ms-powerpoint",
      DocumentFormat::Odt => "application/vnd.oasis.opendocument.text",
      DocumentFormat::Odp => "application/vnd.oasis.opendocument.presentation",
      DocumentFormat::Ods => "application/vnd.oasis.opendocument.spreadsheet",
      DocumentFormat::Odg => "application/vnd.oasis.opendocument.graphics",
      DocumentFormat::Rtf => "application/rtf",
      DocumentFormat::Epub => "application/epub+zip",
      DocumentFormat::Tex => "application/x-tex",
      DocumentFormat::Txt => "text/plain",
      DocumentFormat::Md => "text/markdown",
      DocumentFormat::Html => "text/html",
      DocumentFormat::Csv => "text/csv",
    }
  }

  /// True when the bytes cannot identify this format, so the reported type
  /// is the only signal (txt/md/html/csv).
  pub fn signatureless(&self) -> bool {
    matches!(
      self,
      DocumentFormat::Txt
        | DocumentFormat::Md
        | DocumentFormat::Html
        | DocumentFormat::Csv
    )
  }

  /// Legacy binary Office (OLE/CFB): stored view-only, never served inline,
  /// never converted (Track A2, ADR-044).
  pub fn is_legacy_office(&self) -> bool {
    matches!(
      self,
      DocumentFormat::Doc | DocumentFormat::Xls | DocumentFormat::Ppt
    )
  }

  /// Resolve a bare format key (`pdf`, `docx`, …), case-insensitively.
  pub fn from_ext(ext: &str) -> Option<DocumentFormat> {
    let lower = ext.to_ascii_lowercase();
    DocumentFormat::ALL.iter().copied().find(|f| f.ext() == lower)
  }

  /// Resolve a media type, normalising parameters and case exactly as Bun's
  /// `normaliseMimeType` (`document-formats.ts:288-292`).
  pub fn from_mime(mime: &str) -> Option<DocumentFormat> {
    let normalised = normalise_mime_type(mime)?;
    DocumentFormat::ALL
      .iter()
      .copied()
      .find(|f| normalise_mime_type(f.mime()).as_deref() == Some(normalised.as_str()))
  }

  /// The signature-less format a reported type maps to, or `None`. Only ever
  /// consulted for bytes no container detection claimed.
  pub fn signatureless_for_mime(mime: &str) -> Option<DocumentFormat> {
    DocumentFormat::from_mime(mime).filter(|f| f.signatureless())
  }
}

/// Port of `normaliseMimeType`: strip parameters, trim, lowercase.
pub fn normalise_mime_type(mime: &str) -> Option<String> {
  let trimmed = mime.split(';').next().unwrap_or("").trim().to_lowercase();
  if trimmed.is_empty() {
    None
  } else {
    Some(trimmed)
  }
}

// ---------------------------------------------------------------------------
// ParseLimits — Bun's enforced ceilings, defined once in core::config
// ---------------------------------------------------------------------------

/// Resource ceilings for one parse. Defaults are Bun's production values
/// (`DOCUMENT_RESOURCE_LIMITS`, `document-detect.ts:112-117`, plus the
/// 100 MiB upload ceiling Bun enforces at the route body limit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseLimits {
  /// Input size cap in bytes (100 MiB).
  pub max_input_bytes: u64,
  /// ZIP decompressed-size ceiling in bytes (512 MiB).
  pub max_uncompressed_bytes: u64,
  /// ZIP entry-count ceiling (10,000).
  pub max_zip_entries: usize,
  /// Table-cell ceiling (1,000,000).
  pub max_table_cells: usize,
  /// Extracted-text source cap in UTF-16 code units (100,000).
  pub max_text_source_chars: usize,
  /// Hard parse deadline. Enforced by killing the worker process (Phase 6
  /// §6.3), never by a cooperative timer alone.
  pub deadline: Duration,
}

impl Default for ParseLimits {
  fn default() -> Self {
    ParseLimits {
      max_input_bytes: config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES,
      max_uncompressed_bytes: config::DOCUMENT_MAX_UNCOMPRESSED_BYTES,
      max_zip_entries: config::DOCUMENT_MAX_ZIP_ENTRIES,
      max_table_cells: config::DOCUMENT_MAX_TABLE_CELLS,
      max_text_source_chars: config::MAX_TEXT_SOURCE_CHARS,
      deadline: Duration::from_millis(config::DOCUMENT_PARSE_TIMEOUT_MS),
    }
  }
}

// ---------------------------------------------------------------------------
// Extracted types
// ---------------------------------------------------------------------------

/// Document metadata exposed by the current product. Bun's officeparser
/// frontmatter carries title/author/subject/description; adapters fill what
/// their library exposes (anydoc's model carries none — all `None`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentMetadata {
  pub title: Option<String>,
  pub author: Option<String>,
  pub subject: Option<String>,
  pub description: Option<String>,
}

fn serialize_bytes_base64<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
where
  S: serde::Serializer,
{
  use base64::Engine as _;
  serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn deserialize_bytes_base64<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  use base64::Engine as _;
  use serde::Deserialize as _;
  let text = String::deserialize(deserializer)?;
  base64::engine::general_purpose::STANDARD
    .decode(text.as_bytes())
    .map_err(serde::de::Error::custom)
}

/// An embedded image extracted from a document, ready to be stored as an
/// attachment (Bun `ExtractedImage`, `document-to-markdown.ts:60-65`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedImage {
  pub name: String,
  pub mime_type: String,
  #[serde(
    serialize_with = "serialize_bytes_base64",
    deserialize_with = "deserialize_bytes_base64"
  )]
  pub bytes: Vec<u8>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub alt_text: Option<String>,
}

/// A non-fatal extraction warning. `code` is one of Bun's stable
/// `IngestWarning` codes (`ingest-types.ts:66-76`); routing-level codes
/// (`lossy_conversion`, `extension_mismatch`, `html_scripts_disabled`) are
/// added by Phase 7 routing, not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionWarning {
  pub code: String,
  pub message: String,
}

impl ExtractionWarning {
  pub fn images_not_imported() -> Self {
    ExtractionWarning {
      code: "images_not_imported".to_string(),
      message: "Some images in this document could not be imported. Only the text and the images that were brought across are present.".to_string(),
    }
  }

  pub fn empty_extraction() -> Self {
    ExtractionWarning {
      code: "empty_extraction".to_string(),
      message: "Little or no text could be read from this document. It may be a scan needing OCR.".to_string(),
    }
  }

  pub fn parts_not_read() -> Self {
    ExtractionWarning {
      code: "parts_not_read".to_string(),
      message: "Some parts of this document could not be read, so their content is missing. Open the original file to see everything.".to_string(),
    }
  }

  pub fn document_size_warning() -> Self {
    ExtractionWarning {
      code: "document_size_warning".to_string(),
      message: "This document is large. It was added, but it may be slow to open and search.".to_string(),
    }
  }

  pub fn csv_truncated() -> Self {
    ExtractionWarning {
      code: "csv/truncated".to_string(),
      message: "This spreadsheet has more rows than the table preview can show. The full file is kept as an attachment.".to_string(),
    }
  }

  pub fn csv_parse_fallback() -> Self {
    ExtractionWarning {
      code: "csv/parse_fallback".to_string(),
      message: "This CSV could not be parsed as a table, so its text was imported unchanged. The original file is kept as an attachment.".to_string(),
    }
  }
}

/// The result of a successful extraction: Bun's ingest contract
/// (Markdown for conversion, flattened text for search, images, warnings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedDocument {
  pub format: DocumentFormat,
  /// Flattened search text: whitespace collapsed, trimmed, capped at
  /// `max_text_source_chars` UTF-16 units (Bun `searchText`).
  pub text: String,
  /// Markdown for conversion. `None` only for legacy-document (Bun refuses
  /// conversion there; the bytes are stored view-only).
  pub markdown: Option<String>,
  pub metadata: DocumentMetadata,
  pub images: Vec<ExtractedImage>,
  pub warnings: Vec<ExtractionWarning>,
  /// True when the flattened text hit the source cap, or (signature-less
  /// text) the raw text exceeded it — Bun's `truncated` flag
  /// (`detect-upload.ts:68,221`), extended to containers where Bun slices
  /// silently in `readText` (`document-detect.ts:500`).
  pub truncated: bool,
}

// ---------------------------------------------------------------------------
// Errors — Bun refusal codes, never library error strings
// ---------------------------------------------------------------------------

/// Why a recognised container was refused (Bun `DocumentRefusalDetail`,
/// `document-detect.ts:71`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalDetail {
  LimitExceeded,
  Malformed,
  Timeout,
}

impl RefusalDetail {
  pub fn as_str(&self) -> &'static str {
    match self {
      RefusalDetail::LimitExceeded => "limit_exceeded",
      RefusalDetail::Malformed => "malformed",
      RefusalDetail::Timeout => "timeout",
    }
  }
}

/// A typed parse refusal. The first five variants map 1:1 onto Bun's
/// `DocumentRejectionReason` / `conversion_failed`; the last three are
/// internal transport/coverage states that still map onto Bun codes for
/// callers (see `rejection_reason`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DocumentParseError {
  #[error("empty")]
  Empty,
  #[error("unsupported_type")]
  UnsupportedType,
  #[error("legacy_office")]
  LegacyOffice,
  #[error("password_protected")]
  PasswordProtected,
  #[error("extract_failed")]
  ExtractFailed { detail: RefusalDetail },
  #[error("conversion_failed")]
  ConversionFailed,
  /// No registered parser supports this format. Internal only; every
  /// allowlisted format has a registered parser as of Round B.
  #[error("unsupported parser: {parser_id}")]
  UnsupportedParser { parser_id: String },
  /// The worker process exceeded the deadline and was killed. Internal
  /// transport state; maps to Bun's `extract_failed`/`timeout`.
  #[error("worker timeout")]
  WorkerTimeout,
  /// The worker process could not be spawned or its reply was unreadable.
  /// Internal transport state; maps to Bun's `extract_failed`/`malformed`.
  #[error("worker failed: {0}")]
  WorkerFailed(String),
}

impl DocumentParseError {
  /// Bun's stable rejection-reason string for this refusal.
  pub fn rejection_reason(&self) -> &'static str {
    match self {
      DocumentParseError::Empty => "empty",
      DocumentParseError::UnsupportedType => "unsupported_type",
      DocumentParseError::LegacyOffice => "legacy_office",
      DocumentParseError::PasswordProtected => "password_protected",
      DocumentParseError::ExtractFailed { .. } => "extract_failed",
      DocumentParseError::ConversionFailed => "conversion_failed",
      // UnsupportedParser surfaces as unsupported_type on the wire; this
      // is a boundary-internal mapping, not Bun parity.
      DocumentParseError::UnsupportedParser { .. } => "unsupported_type",
      DocumentParseError::WorkerTimeout => "extract_failed",
      DocumentParseError::WorkerFailed(_) => "extract_failed",
    }
  }

  /// Bun's refusal detail, when this refusal carries one.
  pub fn refusal_detail(&self) -> Option<RefusalDetail> {
    match self {
      DocumentParseError::ExtractFailed { detail } => Some(*detail),
      DocumentParseError::WorkerTimeout => Some(RefusalDetail::Timeout),
      DocumentParseError::WorkerFailed(_) => Some(RefusalDetail::Malformed),
      _ => None,
    }
  }

  pub fn limit_exceeded() -> Self {
    DocumentParseError::ExtractFailed {
      detail: RefusalDetail::LimitExceeded,
    }
  }

  pub fn malformed() -> Self {
    DocumentParseError::ExtractFailed {
      detail: RefusalDetail::Malformed,
    }
  }
}

// ---------------------------------------------------------------------------
// The trait + dispatch
// ---------------------------------------------------------------------------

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
}

/// Length in UTF-16 code units — JavaScript `.length` semantics, which is
/// what Bun's caps count (`document-detect.ts:500`, `detect-upload.ts:221`).
pub fn utf16_len(text: &str) -> usize {
  text.encode_utf16().count()
}

/// True for the ECMAScript `\s` set (WhiteSpace + LineTerminator + BOM),
/// the one definition used by every JS-semantics flatten/trim in the
/// backend (`/\s+/g` collapses, `String.prototype.trim`). Note this is
/// deliberately *not* Rust's `char::is_whitespace`: JS includes U+FEFF and
/// excludes U+0085.
pub fn is_js_whitespace(c: char) -> bool {
  matches!(
    c,
    '\u{0009}'
      | '\u{000A}'
      | '\u{000B}'
      | '\u{000C}'
      | '\u{000D}'
      | '\u{0020}'
      | '\u{00A0}'
      | '\u{1680}'
      | '\u{2000}'..='\u{200A}'
      | '\u{2028}'
      | '\u{2029}'
      | '\u{202F}'
      | '\u{205F}'
      | '\u{3000}'
      | '\u{FEFF}'
  )
}

/// Flatten text for the search index exactly as Bun does
/// (`.replace(/\s+/g, ' ').trim().slice(0, cap)`), returning the text and
/// whether the cap truncated it. Slicing stops at a char boundary at or
/// below the cap (JS can split a surrogate pair; Rust must not).
pub fn flatten_search_text(raw: &str, max_units: usize) -> (String, bool) {
  let mut out = String::with_capacity(raw.len().min(max_units));
  let mut units = 0usize;
  let mut pending_space = false;
  let mut truncated = false;
  for ch in raw.chars() {
    if is_js_whitespace(ch) {
      pending_space = !out.is_empty();
      continue;
    }
    let width = ch.len_utf16();
    let extra = if pending_space { 1 } else { 0 };
    if units + extra + width > max_units {
      truncated = true;
      break;
    }
    if pending_space {
      out.push(' ');
      units += 1;
      pending_space = false;
    }
    out.push(ch);
    units += width;
  }
  // Anything left unflushed past the cap also counts as truncation.
  if !truncated && pending_space {
    // Trailing whitespace is trimmed by Bun; it is not truncation.
  }
  (out, truncated)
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
      let parser = parsers
        .iter()
        .find(|p| p.supports(format))
        .ok_or_else(|| DocumentParseError::UnsupportedParser {
          parser_id: format.ext().to_string(),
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
        && bytes.len() as u64 > config::DOCUMENT_SIZE_WARNING_BYTES
        && !extracted
          .warnings
          .iter()
          .any(|w| w.code == "document_size_warning")
      {
        extracted.warnings.push(ExtractionWarning::document_size_warning());
      }
      Ok(extracted)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn format_tables_match_the_bun_allowlist() {
    assert_eq!(DocumentFormat::ALL.len(), 29);
    for format in DocumentFormat::ALL {
      assert_eq!(DocumentFormat::from_ext(format.ext()), Some(format));
      assert_eq!(DocumentFormat::from_mime(format.mime()), Some(format));
    }
    assert_eq!(
      DocumentFormat::from_mime("text/plain;charset=utf-8"),
      Some(DocumentFormat::Txt)
    );
    assert_eq!(
      DocumentFormat::from_mime("Application/PDF"),
      Some(DocumentFormat::Pdf)
    );
    assert_eq!(DocumentFormat::from_mime("application/zip"), None);
    assert!(DocumentFormat::Txt.signatureless());
    assert!(!DocumentFormat::Tex.signatureless());
    assert!(DocumentFormat::Doc.is_legacy_office());
    assert!(!DocumentFormat::Docx.is_legacy_office());
  }

  #[test]
  fn default_limits_are_the_bun_production_values() {
    let limits = ParseLimits::default();
    assert_eq!(limits.max_input_bytes, 100 * 1024 * 1024);
    assert_eq!(limits.max_uncompressed_bytes, 512 * 1024 * 1024);
    assert_eq!(limits.max_zip_entries, 10_000);
    assert_eq!(limits.max_table_cells, 1_000_000);
    assert_eq!(limits.max_text_source_chars, 100_000);
    assert_eq!(limits.deadline, Duration::from_millis(30_000));
  }

  #[test]
  fn flatten_matches_bun_whitespace_and_cap_semantics() {
    let (text, truncated) = flatten_search_text("  a \n\t b  c ", 100);
    assert_eq!(text, "a b c");
    assert!(!truncated);
    // JS `\s` includes the BOM and excludes U+0085 NEL; Rust's
    // `char::is_whitespace` is the other way round, so the shared JS set
    // is what must be applied.
    assert_eq!(flatten_search_text("a\u{feff}b", 100).0, "a b");
    assert_eq!(flatten_search_text("\u{feff}a", 100).0, "a");
    assert_eq!(flatten_search_text("a\u{85}b", 100).0, "a\u{85}b");
    let (text, truncated) = flatten_search_text("abcdef", 3);
    assert_eq!(text, "abc");
    assert!(truncated);
    // Astral characters count as 2 UTF-16 units and are never split.
    let (text, truncated) = flatten_search_text("a\u{1F600}b", 2);
    assert_eq!(text, "a");
    assert!(truncated);
    let (text, truncated) = flatten_search_text("a\u{1F600}b", 3);
    assert_eq!(text, "a\u{1F600}");
    assert!(truncated);
  }

  #[test]
  fn refusal_codes_are_buns_strings() {
    assert_eq!(DocumentParseError::Empty.rejection_reason(), "empty");
    assert_eq!(
      DocumentParseError::PasswordProtected.rejection_reason(),
      "password_protected"
    );
    assert_eq!(
      DocumentParseError::limit_exceeded().refusal_detail(),
      Some(RefusalDetail::LimitExceeded)
    );
    assert_eq!(RefusalDetail::Timeout.as_str(), "timeout");
  }
}
