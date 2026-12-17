//! Extracted types crossing the parser boundary, plus the refusal detail
//! carried by `DocumentParseError`.

use serde::{Deserialize, Serialize};

use super::format::DocumentFormat;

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
      message: "Little or no text could be read from this document. It may be a scan needing OCR."
        .to_string(),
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
      message: crate::core::config::DOCUMENT_SIZE_WARNING_MESSAGE.to_string(),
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
  /// Markdown for conversion. `None` for legacy-document and ODG (Bun
  /// refuses conversion there; the bytes are stored view-only), and when the
  /// consumer asked for search text only (`ExtractionWants`).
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
