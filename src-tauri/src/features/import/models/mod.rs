//! Canonical types for the one shared ingestion pipeline (plan Phase 7;
//! port of `src/server/ingest/ingest-types.ts`, `detect-upload.ts`,
//! `routing.ts` and the shared image/media format policy).
//!
//! The pipeline is consumed by both the attachment upload route and the
//! import route family; no route owns detection or conversion logic.
//! Refusals are structured values ([`IngestFailure`]), never thrown
//! strings, so the HTTP layer maps them to Bun's exact statuses and
//! codes without guessing.

mod formats;
mod intent;
mod prepared;
mod upload;

pub use formats::{
  accepted_image_format_for, accepted_media_format_for, AcceptedImageFormat,
  AcceptedMediaFormat, ACCEPTED_IMAGE_FORMATS, ACCEPTED_MEDIA_FORMATS,
};
pub use intent::{ImportIntent, IngestFailure, IngestRejectionReason, IngestWarning};
pub use prepared::{
  AttachToPage, CommittedImport, IngestDependencies, IngestFileInput, PrepareResult,
  PreparedAttachment, PreparedImage, PreparedImport, PreparedPage, PreparedProvenance,
  DEFAULT_IMPORTED_PAGE_TITLE, IMPORT_SOURCE_FILE,
};
pub use upload::{DetectedUpload, UploadKind, UploadShape};

#[cfg(test)]
mod tests;
