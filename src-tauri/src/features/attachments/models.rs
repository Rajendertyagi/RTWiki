//! Attachment canonical types and read-path policy (Phase 5 Round B).
//!
//! Faithful port of the read-side pieces of:
//! - `src/server/attachments/attachment-repository.ts` (`AttachmentRecord`,
//!   `AttachmentKind`, visibility sets — storage mechanics live in
//!   `repo.rs`);
//! - `src/server/attachments/attachment-ai-summary.ts` (the AI metadata
//!   summary and the one `hasExtractedText` definition);
//! - `src/server/attachments/content-disposition.ts` (the two document
//!   CSPs and the `Content-Disposition` builder);
//! - the read-path slice of `src/shared/attachments/document-formats.ts`
//!   (mime → extension/signature-less lookup and the legacy-Office set).
//!   Byte detection for NEW uploads is Phase 7 and is deliberately not
//!   ported here; only the stored-mime lookups the read routes make are.
//!
//! Retention thresholds are the shared constants
//! (`TRASHED_ATTACHMENT_RETENTION_DAYS`, `src/shared/constants/index.ts:520`;
//! the 30-day unreferenced age, `attachment-retention.ts:86`), defined
//! once here.

use crate::features::pages::models::js_trim;
use serde::{Deserialize, Serialize};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Central constants (single source of truth)
// ---------------------------------------------------------------------------

/// How long a soft-deleted attachment is kept before the startup purge may
/// reclaim it, in days (`TRASHED_ATTACHMENT_RETENTION_DAYS`).
pub const TRASHED_ATTACHMENT_RETENTION_DAYS: i64 = 30;

/// The default minimum age before an unreferenced attachment may be
/// reclaimed, in milliseconds (`DEFAULT_UNREFERENCED_MIN_AGE_MS`,
/// `attachment-retention.ts:86`): 30 days since upload.
pub const DEFAULT_UNREFERENCED_MIN_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Milliseconds per day (`MS_PER_DAY` in Bun's retention module).
pub const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// Longest stored display name, in UTF-16 units (`normaliseOriginalName`'s
/// 120-character cap, `attachment-repository.ts:375`).
pub const MAX_STORED_NAME_CHARS: usize = 120;

/// The policy a **downloaded** document is served under
/// (`DOCUMENT_CONTENT_SECURITY_POLICY`, `content-disposition.ts:13`).
pub const DOCUMENT_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";

/// The policy a document served **inline** is served under
/// (`DOCUMENT_VIEW_CONTENT_SECURITY_POLICY`, `content-disposition.ts:55`).
/// Deliberately a separate name for the same measured value, exactly as
/// Bun keeps them separate.
pub const DOCUMENT_VIEW_CONTENT_SECURITY_POLICY: &str = DOCUMENT_CONTENT_SECURITY_POLICY;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Service-layer error type for the attachments slice. Bun's attachment
/// routes catch nothing except the best-effort reindex, so every failure
/// here answers the generic 500 at the HTTP boundary; `rusqlite`
/// internals never surface.
#[derive(Debug, Error)]
pub enum AttachmentError {
  /// Any core/database failure (SQLite, worker shutdown, …).
  #[error(transparent)]
  Database(#[from] crate::core::error::CoreError),
}

impl From<rusqlite::Error> for AttachmentError {
  fn from(err: rusqlite::Error) -> Self {
    AttachmentError::Database(crate::core::error::CoreError::Database(err))
  }
}

/// Result alias for attachments-slice operations.
pub type AttachmentResult<T> = std::result::Result<T, AttachmentError>;

// ---------------------------------------------------------------------------
// Attachment record (Bun `AttachmentRecord`)
// ---------------------------------------------------------------------------

/// What an attachment holds (`AttachmentKind`). Derived from the stored
/// type, and stored too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentKind {
  #[serde(rename = "image")]
  Image,
  #[serde(rename = "document")]
  Document,
  #[serde(rename = "media")]
  Media,
}

impl AttachmentKind {
  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      AttachmentKind::Image => "image",
      AttachmentKind::Document => "document",
      AttachmentKind::Media => "media",
    }
  }

  /// Bun `toRecord`'s mapping: `document` and `media` keep their stored
  /// value; anything else (including `image` and unknown strings) reads
  /// as `image`.
  pub fn from_stored(value: &str) -> AttachmentKind {
    match value {
      "document" => AttachmentKind::Document,
      "media" => AttachmentKind::Media,
      _ => AttachmentKind::Image,
    }
  }
}

/// One catalogue row's metadata (never its bytes).
/// `deleted_at` is null for a living attachment; the trash timestamp for
/// a soft-deleted one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRecord {
  pub id: String,
  pub mime_type: String,
  pub byte_size: i64,
  pub kind: AttachmentKind,
  pub extracted_text: Option<String>,
  pub original_name: Option<String>,
  pub checksum: Option<String>,
  pub created_at: String,
  pub deleted_at: Option<String>,
}

/// Which rows a read may see (`AttachmentVisibility`). The default is
/// deliberately `living`: every ordinary read path must exclude trashed
/// rows without each caller remembering a `WHERE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentVisibility {
  Living,
  Trashed,
  Any,
}

impl AttachmentVisibility {
  /// The static `WHERE` fragment for this set (Bun `VISIBILITY_WHERE`).
  pub fn where_clause(&self) -> &'static str {
    match self {
      AttachmentVisibility::Living => "deleted_at IS NULL",
      AttachmentVisibility::Trashed => "deleted_at IS NOT NULL",
      AttachmentVisibility::Any => "1 = 1",
    }
  }
}

// ---------------------------------------------------------------------------
// AI summary (Bun `attachment-ai-summary.ts`)
// ---------------------------------------------------------------------------

/// The metadata an external AI may see for an attachment (ADR-057).
/// Deliberately excludes bytes and extracted text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiAttachmentSummary {
  pub id: String,
  pub original_name: Option<String>,
  pub mime_type: String,
  pub kind: AttachmentKind,
  pub byte_size: i64,
  pub has_extracted_text: bool,
}

/// Whether an attachment row carries extracted text an AI can read — the
/// one definition shared by the AI list summaries and the `/text` route.
pub fn has_extracted_text(extracted_text: Option<&str>) -> bool {
  matches!(extracted_text, Some(text) if !text.is_empty())
}

/// One definition for both AI list endpoints (page-scoped and global).
pub fn to_ai_attachment_summary(record: &AttachmentRecord) -> AiAttachmentSummary {
  AiAttachmentSummary {
    id: record.id.clone(),
    original_name: record.original_name.clone(),
    mime_type: record.mime_type.clone(),
    kind: record.kind,
    byte_size: record.byte_size,
    has_extracted_text: has_extracted_text(record.extracted_text.as_deref()),
  }
}

// ---------------------------------------------------------------------------
// Document formats (read-path slice of `document-formats.ts`)
// ---------------------------------------------------------------------------

/// A document format RTWiki accepts: the only type recorded and served
/// for it, the extension used when offering it for download, and whether
/// its bytes cannot identify it (signature-less).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedDocumentFormat {
  pub mime: &'static str,
  pub ext: &'static str,
  pub signatureless: bool,
}

/// Formats accepted for document attachment, in Bun's list order
/// (`ACCEPTED_DOCUMENT_FORMATS`, `document-formats.ts:77-185`).
pub const ACCEPTED_DOCUMENT_FORMATS: &[AcceptedDocumentFormat] = &[
  AcceptedDocumentFormat { mime: "application/pdf", ext: "pdf", signatureless: false },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ext: "docx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-word.document.macroEnabled.12",
    ext: "docm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    ext: "dotx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-word.template.macroEnabled.12",
    ext: "dotm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ext: "pptx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
    ext: "pptm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.template",
    ext: "potx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.template.macroEnabled.12",
    ext: "potm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
    ext: "ppsx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
    ext: "ppsm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ext: "xlsx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-excel.sheet.macroEnabled.12",
    ext: "xlsm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    ext: "xltx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-excel.template.macroEnabled.12",
    ext: "xltm",
    signatureless: false,
  },
  AcceptedDocumentFormat { mime: "application/msword", ext: "doc", signatureless: false },
  AcceptedDocumentFormat { mime: "application/vnd.ms-excel", ext: "xls", signatureless: false },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint",
    ext: "ppt",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.text",
    ext: "odt",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.presentation",
    ext: "odp",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.spreadsheet",
    ext: "ods",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.graphics",
    ext: "odg",
    signatureless: false,
  },
  AcceptedDocumentFormat { mime: "application/rtf", ext: "rtf", signatureless: false },
  AcceptedDocumentFormat { mime: "application/epub+zip", ext: "epub", signatureless: false },
  AcceptedDocumentFormat { mime: "application/x-tex", ext: "tex", signatureless: false },
  AcceptedDocumentFormat { mime: "text/plain", ext: "txt", signatureless: true },
  AcceptedDocumentFormat { mime: "text/markdown", ext: "md", signatureless: true },
  AcceptedDocumentFormat { mime: "text/html", ext: "html", signatureless: true },
  AcceptedDocumentFormat { mime: "text/csv", ext: "csv", signatureless: true },
];

/// The legacy binary Office MIME types (Track A2): stored and previewed
/// view-only in a File Note, but never served inline on `/view`.
pub const LEGACY_OFFICE_MIME_TYPES: [&str; 3] = [
  "application/msword",
  "application/vnd.ms-excel",
  "application/vnd.ms-powerpoint",
];

/// Strips parameters from a media type, lowercased (`normaliseMimeType`):
/// `text/plain;charset=utf-8` reads as `text/plain`.
pub fn normalise_mime_type(mime: Option<&str>) -> Option<String> {
  let mime = mime?;
  let trimmed = mime.split(';').next().unwrap_or("").trim().to_lowercase();
  if trimmed.is_empty() {
    None
  } else {
    Some(trimmed)
  }
}

/// A type RTWiki accepts as a document, or `None` (`acceptedDocumentFormatFor`).
pub fn accepted_document_format_for(mime: Option<&str>) -> Option<AcceptedDocumentFormat> {
  let normalised = normalise_mime_type(mime)?;
  ACCEPTED_DOCUMENT_FORMATS
    .iter()
    .copied()
    .find(|format| normalise_mime_type(Some(format.mime)).as_deref() == Some(normalised.as_str()))
}

/// Whether a MIME type is a legacy binary Office format
/// (`isLegacyOfficeMimeType`).
pub fn is_legacy_office_mime_type(mime: Option<&str>) -> bool {
  match normalise_mime_type(mime) {
    Some(normalised) => LEGACY_OFFICE_MIME_TYPES.contains(&normalised.as_str()),
    None => false,
  }
}

/// Whether a document's bytes may be handed back to a browser inline
/// (`isServableDocument`, `attachment-routes.ts:780-783`): an accepted
/// format that is neither signature-less nor legacy binary Office.
pub fn is_servable_document(mime: &str) -> bool {
  match accepted_document_format_for(Some(mime)) {
    Some(format) => !format.signatureless && !is_legacy_office_mime_type(Some(mime)),
    None => false,
  }
}

// ---------------------------------------------------------------------------
// Import provenance record (read side; `provenance-repository.ts`)
// ---------------------------------------------------------------------------

/// Import provenance: a snapshot of the import event, stored in its own
/// table with no foreign key to `pages` (ADR-024 §4). The write path is
/// Phase 7; the read functions live in `repo.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSourceRecord {
  pub id: String,
  pub page_id: String,
  pub attachment_id: String,
  pub source_kind: String,
  pub original_name: String,
  pub byte_size: i64,
  pub checksum: String,
  pub mime_type: String,
  pub created_at: String,
}

// ---------------------------------------------------------------------------
// Content-Disposition (port of `content-disposition.ts`)
// ---------------------------------------------------------------------------

/// How much of a name to keep before it stops being a filename.
const MAX_DISPLAY_NAME_CHARS: usize = 120;

/// Builds the `Content-Disposition` value for offering a document for
/// download or inline view: the plain `filename=` for old clients and
/// the RFC 5987 `filename*=` form current browsers prefer.
pub fn content_disposition(
  kind: &str,
  original_name: Option<&str>,
  fallback_extension: &str,
) -> String {
  let safe_ascii = ascii_fallback_name(original_name, fallback_extension);
  let encoded = encode_rfc5987(original_name, fallback_extension);
  format!("{kind}; filename=\"{safe_ascii}\"; filename*=UTF-8''{encoded}")
}

/// A plain-ASCII name for clients that do not read `filename*`: anything
/// outside a conservative set becomes `_`, runs collapse, leading marks
/// are stripped, and a usable extension is guaranteed.
fn ascii_fallback_name(original_name: Option<&str>, fallback_extension: &str) -> String {
  let base = base_name(original_name);
  let mut without_marks = String::with_capacity(base.len());
  for ch in base.chars() {
    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ' ' | '-') {
      without_marks.push(ch);
    } else {
      without_marks.push('_');
    }
  }
  let mut collapsed = String::with_capacity(without_marks.len());
  let mut previous_underscore = false;
  for ch in without_marks.chars() {
    if ch == '_' {
      if previous_underscore {
        continue;
      }
      previous_underscore = true;
    } else {
      previous_underscore = false;
    }
    collapsed.push(ch);
  }
  let stripped = collapsed.trim_start_matches([' ', '.', '_', '-']);
  let bounded: String = stripped.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
  let with_extension = if has_usable_extension(&bounded) {
    bounded
  } else if bounded.is_empty() {
    format!("document.{fallback_extension}")
  } else {
    format!("{bounded}.{fallback_extension}")
  };
  if !with_extension.is_empty() && with_extension.chars().all(|c| c == '.') {
    format!("document.{fallback_extension}")
  } else {
    with_extension
  }
}

/// `/\.[A-Za-z0-9]{1,8}$/` — a trailing dot followed by 1–8 alphanumerics.
fn has_usable_extension(name: &str) -> bool {
  let Some(dot) = name.rfind('.') else {
    return false;
  };
  let ext = &name[dot + 1..];
  !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The percent-encoded UTF-8 form, built from the base name with
/// anything that could terminate a header encoded away.
fn encode_rfc5987(original_name: Option<&str>, fallback_extension: &str) -> String {
  let base = base_name(original_name);
  let source = if base.is_empty() {
    format!("document.{fallback_extension}")
  } else {
    base
  };
  // JS `source.slice(0, 200)` counts UTF-16 units; a split surrogate
  // decodes lossily (only reachable at the cap boundary).
  let units: Vec<u16> = source.encode_utf16().take(200).collect();
  let sliced = String::from_utf16_lossy(&units);
  let mut out = String::with_capacity(sliced.len());
  for byte in sliced.as_bytes() {
    let ch = *byte as char;
    if matches!(ch, '"' | '\r' | '\n' | ';' | '\\') || *byte < 0x21 || *byte > 0x7e {
      out.push_str(&format!("%{:02X}", byte));
    } else {
      out.push(ch);
    }
  }
  out
}

/// The name with no directory part, control characters removed and
/// JS-trimmed (`baseName`).
fn base_name(original_name: Option<&str>) -> String {
  let Some(original_name) = original_name else {
    return String::new();
  };
  let last_separator = original_name
    .rfind(|c| c == '/' || c == '\\')
    .map(|index| index + 1)
    .unwrap_or(0);
  let trimmed = &original_name[last_separator..];
  let cleaned: String = trimmed
    .chars()
    .filter(|ch| {
      let code = *ch as u32;
      code > 0x1f && code != 0x7f
    })
    .collect();
  js_trim(&cleaned).to_string()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn disposition_plain_and_unicode_names() {
    assert_eq!(
      content_disposition("attachment", Some("lecture.pdf"), "pdf"),
      "attachment; filename=\"lecture.pdf\"; filename*=UTF-8''lecture.pdf"
    );
    // Non-ASCII: ASCII fallback underscores it; RFC 5987 percent-encodes
    // the UTF-8 bytes (é = 0xC3 0xA9).
    assert_eq!(
      content_disposition("inline", Some("café.pdf"), "pdf"),
      "inline; filename=\"caf_.pdf\"; filename*=UTF-8''caf%C3%A9.pdf"
    );
  }

  #[test]
  fn disposition_traversal_and_missing_names() {
    // Directory parts never reach the header.
    assert_eq!(
      content_disposition("attachment", Some("../../etc/passwd"), "pdf"),
      "attachment; filename=\"passwd.pdf\"; filename*=UTF-8''passwd"
    );
    assert_eq!(
      content_disposition("attachment", None, "pdf"),
      "attachment; filename=\"document.pdf\"; filename*=UTF-8''document.pdf"
    );
    assert_eq!(
      content_disposition("attachment", Some("..."), "pdf"),
      "attachment; filename=\"document.pdf\"; filename*=UTF-8''..."
    );
  }

  #[test]
  fn disposition_header_breakers_are_encoded() {
    // A quote/semicolon/CR/LF in the name cannot end the header: the
    // ASCII form replaces them, the encoded form percent-encodes them.
    let value = content_disposition("attachment", Some("a\"b;c\nd.pdf"), "pdf");
    assert!(!value.contains('\n'), "{value}");
    assert!(value.contains("%22"), "{value}");
    assert!(value.contains("%3B"), "{value}");
    // The LF itself was stripped as a control character by baseName.
    assert!(!value.contains("%0A"), "{value}");
  }

  #[test]
  fn format_lookups_match_bun_policy() {
    assert_eq!(
      accepted_document_format_for(Some("application/pdf")).map(|f| f.ext),
      Some("pdf")
    );
    // Parameters and case are normalised away.
    assert_eq!(
      accepted_document_format_for(Some("Text/Plain;charset=utf-8")).map(|f| f.ext),
      Some("txt")
    );
    assert!(accepted_document_format_for(Some("text/plain"))
      .is_some_and(|f| f.signatureless));
    assert_eq!(accepted_document_format_for(Some("image/png")), None);
    assert!(is_legacy_office_mime_type(Some("application/msword")));
    assert!(!is_legacy_office_mime_type(Some("application/pdf")));
    assert!(is_servable_document("application/pdf"));
    assert!(!is_servable_document("text/plain"));
    assert!(!is_servable_document("application/msword"));
    assert!(!is_servable_document("image/png"));
  }

  #[test]
  fn kind_mapping_matches_bun_torecord() {
    assert_eq!(AttachmentKind::from_stored("document"), AttachmentKind::Document);
    assert_eq!(AttachmentKind::from_stored("media"), AttachmentKind::Media);
    assert_eq!(AttachmentKind::from_stored("image"), AttachmentKind::Image);
    assert_eq!(AttachmentKind::from_stored("bogus"), AttachmentKind::Image);
  }
}
