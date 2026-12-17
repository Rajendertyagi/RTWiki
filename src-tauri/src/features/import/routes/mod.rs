//! Import HTTP routes (plan Phase 7) — port of `src/server/routes/import.ts`
//! mounted at `/api/import`, plus the bounded multipart reader both upload
//! routes share.
//!
//! | Bun route | Rust |
//! |---|---|
//! | `POST /api/import` (ai-safe) | `import_file` |
//! | `POST /api/import/preview` | `preview_import` (undocumented) |
//! | `DELETE /api/import/preview/{id}` | `discard_preview` (undocumented) |
//! | `POST /api/import/confirm` | `confirm_import` (undocumented) |
//! | `POST /api/import/file-note-revision` | `file_note_revision` (undocumented) |
//!
//! Order inside every route is Bun's and load-bearing: the same-origin guard
//! (app-wide middleware, as Bun's app-level guard fires first), then the
//! 100 MiB body limit, then the multipart media-type check (import family
//! only), then field validation, then detection/conversion, then the write
//! transaction.

mod fields;
mod handlers_import;
mod handlers_revision;
mod multipart;
mod response;
mod router;

pub use multipart::{
    import_multipart_error_response, read_multipart_with_limit, MultipartPolicy, MultipartReadError,
};
pub use router::import_router;

pub(crate) use handlers_import::__path_import_file;
