//! Attachment service: business rules over the repository cores
//! (Phase 5 Round B) — port of the read/operation half of
//! `src/server/attachments/attachment-routes.ts` (everything except
//! upload and `/markdown`, which are Phase 7), `attachment-retention.ts`
//! in full, and the operation-logging half of
//! `attachment-operations.ts`.
//!
//! Bun functions take a synchronous `Database`; the Rust split mirrors
//! the pages slice: `*_core` functions take `&mut Connection` inside the
//! caller's transaction on the DB worker thread, and the public async
//! wrappers submit one closure each. Transaction boundaries are Bun's:
//! soft-delete/restore/permanent-delete commit their mutation and their
//! `operation_log` row together; the trashed purge is one transaction;
//! the unreferenced reclaim opens none. The post-trash search reindex
//! is best-effort after commit, exactly as Bun's
//! `reindexAfterTrashChange` (a failure there is swallowed, never
//! reported to the client).
//!
//! Retention is **internal-only in Bun**: `bootstrap.ts:485,516` runs
//! the purge and the reclaim once at startup; no route exposes either.
//! They are ported here as service functions with tests; wiring them
//! into Rust startup is Phase 8 lifecycle work. Likewise import
//! provenance has no GET endpoint in Bun — `getImportSourceByPage` is
//! read only inside the import write path — so the read functions are
//! ported and tested here and the write path stays Phase 7. No
//! endpoint is invented for either (plan Phase 5 task 10).

mod common;
mod reads;
mod retention;
mod trash;

pub use crate::features::attachments::models::AttachmentDownload;
pub use common::{
  log_attachment_operation_core, to_response_value, LOCAL_CLIENT_ACTOR, SYSTEM_ACTOR,
};
pub use reads::{
  get_bytes, get_download, get_living, list_living_page, list_page_attachments, list_trashed,
};
pub use retention::{
  find_unreferenced_attachments, purge_expired_trashed_attachments,
  reclaim_unreferenced_attachments, FailedReclaim, RetainedTrashed, RetentionResult,
  TrashedPurgeResult, TrashedRetentionReason, UnreferencedAttachment,
};
pub use trash::{
  get_import_source, get_import_source_by_page, permanent_delete_attachment, restore_attachment,
  soft_delete_attachment,
};
