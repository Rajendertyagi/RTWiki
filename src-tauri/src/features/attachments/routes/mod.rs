//! Attachment HTTP routes (Phase 5 Round B) — port of
//! `src/server/attachments/attachment-routes.ts` (read/operation half)
//! plus `GET /api/pages/{id}/attachments` from
//! `src/server/routes/pages.ts:384-412` (deferred from Phase 4, now in
//! scope), mounted at `/api/attachments`.
//!
//! Bun route inventory and disposition:
//!
//! | Bun route | Rust |
//! |---|---|
//! | `POST /api/attachments` (ai-safe upload) | `upload_attachment` (Phase 7; one shared ingest pipeline) |
//! | `GET /api/attachments` (ai-safe list) | `list_attachments` |
//! | `GET /api/attachments/trash` | `list_trash` (undocumented, unannotated) |
//! | `GET /api/attachments/{id}` (ai-safe download) | `download_attachment` |
//! | `GET /api/attachments/{id}/view` | `view_attachment` (undocumented, unannotated) |
//! | `GET /api/attachments/{id}/text` (ai-safe) | `get_attachment_text` |
//! | `GET /api/attachments/{id}/markdown` (ai-safe) | `get_attachment_markdown` (Phase 7) |
//! | `DELETE /api/attachments/{id}` | `soft_delete_attachment` (undocumented) |
//! | `POST /api/attachments/{id}/restore` | `restore_attachment` (undocumented) |
//! | `DELETE /api/attachments/{id}/permanent` | `permanent_delete_attachment` (undocumented) |
//! | `GET /api/pages/{id}/attachments` (ai-safe) | `list_page_attachments` (registered in the pages router) |
//!
//! The same-origin refusal Bun repeats per-route on the mutating
//! handlers is already applied app-wide by the origin guard in
//! `http/router.rs`, exactly as Bun's app-level guard (`app.ts:238-240`)
//! fires before these handlers in production — so it is not duplicated
//! here. Bun's `available` flag (`Boolean(deps.dataDir)`, `app.ts:289`)
//! has no Rust counterpart: the embedded backend always has its data
//! directory, so the 503 branch is unreachable and unported.
//!
//! OpenAPI: the six ported `ai-safe` operations are annotated with the
//! exact capture `operationId`s, summaries, descriptions, parameters and
//! request bodies (Phase 0 capture). The undocumented operations stay
//! unannotated, exactly as Bun's `generateSpecs` skip leaves them out.

mod helpers;
mod markdown;
mod read;
mod router;
mod trash;
mod upload;

pub use router::attachments_router;

pub(crate) use helpers::{is_integer, js_number};
pub(crate) use markdown::__path_get_attachment_markdown;
pub(crate) use read::{
  __path_download_attachment, __path_get_attachment_text, __path_list_attachments,
};
pub(crate) use trash::{__path_list_page_attachments, list_page_attachments};
pub(crate) use upload::__path_upload_attachment;
