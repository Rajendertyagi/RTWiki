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

mod disposition;
mod error;
mod formats;
mod record;

pub use disposition::{
  content_disposition, DOCUMENT_CONTENT_SECURITY_POLICY, DOCUMENT_VIEW_CONTENT_SECURITY_POLICY,
};
pub use error::{AttachmentError, AttachmentResult};
pub use formats::{
  accepted_document_format_for, is_legacy_office_mime_type, is_servable_document,
  normalise_mime_type, AcceptedDocumentFormat, ImportSourceRecord, ACCEPTED_DOCUMENT_FORMATS,
  LEGACY_OFFICE_MIME_TYPES, MAX_STORED_NAME_CHARS,
};
pub use record::{
  has_extracted_text, to_ai_attachment_summary, AiAttachmentSummary, AttachmentKind,
  AttachmentRecord, AttachmentVisibility, DEFAULT_UNREFERENCED_MIN_AGE_MS, MS_PER_DAY,
  TRASHED_ATTACHMENT_RETENTION_DAYS,
};

#[cfg(test)]
mod tests;
