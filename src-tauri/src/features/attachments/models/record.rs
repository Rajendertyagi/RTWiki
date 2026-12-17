//! Attachment catalogue records, visibility sets and the AI metadata
//! summary.

use serde::{Deserialize, Serialize};

/// How long a soft-deleted attachment is kept before the startup purge may
/// reclaim it, in days (`TRASHED_ATTACHMENT_RETENTION_DAYS`).
pub const TRASHED_ATTACHMENT_RETENTION_DAYS: i64 = 30;

/// The default minimum age before an unreferenced attachment may be
/// reclaimed, in milliseconds (`DEFAULT_UNREFERENCED_MIN_AGE_MS`,
/// `attachment-retention.ts:86`): 30 days since upload.
pub const DEFAULT_UNREFERENCED_MIN_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Milliseconds per day (`MS_PER_DAY` in Bun's retention module).
pub const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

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
