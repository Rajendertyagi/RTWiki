//! The one shared ingestion pipeline (plan Phase 7; port of
//! `src/server/ingest/ingest-file.ts`, `detect-upload.ts`, `routing.ts` and
//! `csv-to-markdown.ts`).
//!
//! Both HTTP consumers use this module: the attachment upload route
//! (`POST /api/attachments`), and the import route family
//! (`/api/import`, `/preview`, `/confirm`, `/file-note-revision`), plus the
//! attachment Markdown route. No route owns detection, storage or
//! conversion logic.
//!
//! Stages, exactly as Bun's `prepareImport` / `commit*` split:
//!
//! ```text
//! source validation -> name validation -> reported-type hints
//!   -> detect (documents::detect + image/media structure)
//!   -> route (intent / target / warnings)
//!   -> convert (Markdown + warnings, images get ids)
//!   -> build descriptor (attachment, page, provenance, images)
//!   -> commit (ONE transaction: attachment, images, page, provenance,
//!              or attach-to-page revision + CAS update + operation)
//! ```
//!
//! Detection and conversion run before any write lock is taken, which is
//! what makes preview possible: `prepare_import` touches no database. The
//! commit wrappers replay the descriptor inside `BEGIN IMMEDIATE`, so a
//! failure in any item of a multi-file confirm rolls the whole set back.

mod bytes;
mod commit;
mod content;
mod csv;
mod detect;
mod file_notes;
mod formats;
mod images;
mod prepare;

pub use bytes::{checksum_of, sha256, slice_utf16_units};
pub use commit::{
    commit_prepared_import, commit_prepared_import_core, commit_prepared_imports, CommitError,
};
pub use content::{document_to_markdown, imported_note_title};
pub use csv::csv_to_markdown;
pub use detect::{
    classify_upload, detect_upload, extract_through_worker, resolve_upload, ClassifiedInput,
    ClassifiedUpload,
};
pub use file_notes::{ingest_file, replace_file_note_attachment, FileNoteRevisionInput};
pub use formats::{
    accepted_format_for_extension, extension_of, hinted_text_type_for, route_import,
    source_code_language_for, ImportRoute,
};
pub use images::{
    detect_image_format, detect_media_format, looks_like_svg, pixel_count, read_dimensions,
};
pub use prepare::{normalise_original_name, prepare_import};

#[cfg(test)]
mod tests;
