//! Attachments slice (plan §2.2): `models` (canonical types, document
//! format policy, content-disposition encoding), `repo` (parameterised
//! SQL over the single DB worker), `service` (read composition, trash
//! operations with operation logging, retention sweeps, provenance
//! reads) and `routes` (Phase 5 Round B HTTP handlers).
//!
//! Upload, `/markdown` conversion and the ingest write path are
//! Phase 7 and deliberately absent here.

pub mod models;
pub mod repo;
pub mod routes;
pub mod service;

#[cfg(test)]
pub(crate) mod test_support;

pub use models::{
  accepted_document_format_for, content_disposition, has_extracted_text,
  is_legacy_office_mime_type, is_servable_document, AiAttachmentSummary, AttachmentError,
  AttachmentKind, AttachmentRecord, AttachmentResult, AttachmentVisibility, ImportSourceRecord,
  ACCEPTED_DOCUMENT_FORMATS, DEFAULT_UNREFERENCED_MIN_AGE_MS, DOCUMENT_CONTENT_SECURITY_POLICY,
  DOCUMENT_VIEW_CONTENT_SECURITY_POLICY, TRASHED_ATTACHMENT_RETENTION_DAYS,
};
pub use service::{
  find_unreferenced_attachments, get_import_source, get_import_source_by_page,
  list_page_attachments, purge_expired_trashed_attachments, reclaim_unreferenced_attachments,
  RetentionResult, TrashedPurgeResult, TrashedRetentionReason, UnreferencedAttachment,
};
