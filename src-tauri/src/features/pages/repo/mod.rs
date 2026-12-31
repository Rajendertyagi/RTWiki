//! Page repository: parameterised SQL over the single DB worker
//! (Phase 3 tasks 2, 5-repo-part, 6-repo-part, 7-repo-part).
//!
//! Faithful port of `src/server/repositories/page-repository.ts` —
//! every exported function is ported (see the Round A report table).
//! Bun functions take a synchronous `Database`; the Rust split is:
//!
//! - **Sync cores** (`*_core`, taking `&mut Connection`): run on the DB
//!   worker thread inside a submitted closure. Bun `*Core` functions
//!   assume the caller already holds `BEGIN IMMEDIATE` and never open
//!   one; the Rust cores preserve that contract exactly. Non-`Core`
//!   Bun functions that run bare statements (`createPage`,
//!   `reindexPageSearch`, reads) are also cores here — they open no
//!   transaction, exactly as in Bun.
//! - **Async wrappers** (Bun names): submit one closure to
//!   [`DbWorker`]. Where Bun has a transactional wrapper
//!   (`updatePage`, `softDeletePage`, `restorePage`,
//!   `permanentlyDeletePage`, `movePage`, `pruneRecoveryData`,
//!   `duplicatePage`), the closure runs `BEGIN IMMEDIATE` …
//!   `COMMIT`/`ROLLBACK` with identical semantics.
//!
//! **Where the repository ends and the service begins (Bun):**
//! `page-service.ts` owns everything that needs a *decision* before
//! SQL: content validation per type (`resolveCreatedContent`,
//! `validateReplacementContent`), searchable-text computation
//! (`searchContentForPage` = extraction + attachment composition),
//! revision capture and operation logging (`captureRevisionCore`,
//! `logOperationCore`), actor resolution, template resolution, batch
//! normalisation/ordering (`createPagesBatch`, `movePages`,
//! `softDeletePages`, `restorePages`), conversion pairs, and the
//! backlink-snippet/backlink-count merges. The repository owns only
//! storage mechanics: rows, CAS updates, sibling reindexing, search
//! row upserts, link rows, hierarchy walks and snapshot reads/writes.
//! Round B ports the service layer on top of these cores unchanged.
//!
//! SQL text (including every `ORDER BY` and the `rowid` tie-breaks) is
//! copied verbatim from Bun. The one systematic addition: page SELECT
//! lists append `structure_version` (Bun reads it via a separate
//! `getStructureVersion` query; values are identical, one read is
//! complete). Revision/operation reads use explicit column lists
//! instead of Bun's `SELECT *` (same columns, same order).

use super::models::{
  checked_next_version, ensure_safe_js_int, js_trim, BacklinkRef, ChildSnapshot, ListPagesOptions,
  MovePageResult, NoteColor, NoteIcon, OperationKind, OperationRecord, OperationStatus, Page,
  PageError, PageListResult, PageResult, PageSummary, PageType, PruneResult, RecoveryActor,
  RevisionCaptureKind, RevisionSnapshot, SiblingRef, MAX_SAFE_JS_INT, RECOVERY_RETENTION_DAYS,
};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

mod common;
mod hierarchy;
mod links;
mod page_update;
mod pages_crud;
mod restore;
mod revisions;
mod search;
mod structure;
mod trash;

pub use hierarchy::{
  get_parent_id, get_parent_id_core, list_child_refs, list_child_refs_core, move_page,
  move_page_core,
};
pub use links::{
  copy_outgoing_links_core, count_backlinks_by_target, count_backlinks_by_target_core,
  list_backlinks, list_backlinks_core, list_outgoing_link_targets, list_outgoing_link_targets_core,
  list_outgoing_links, list_outgoing_links_core, replace_outgoing_links_core,
};
pub use page_update::{update_page, update_page_core, UpdatePageCoreFields};
pub use pages_crud::{
  create_page, create_page_core, duplicate_page, duplicate_page_core, get_page, get_page_core,
  get_page_or_throw, get_page_or_throw_core, next_child_position, next_child_position_core,
  reindex_page_search, reindex_page_search_core, CreatePageCoreArgs,
};
pub use restore::{
  permanently_delete_page, permanently_delete_page_core, restore_living_page_core, restore_page,
  restore_page_core, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
};
pub use revisions::{
  find_latest_pre_delete_revision, find_latest_pre_delete_revision_core, get_revision,
  get_revision_core, insert_operation_core, insert_revision_core, list_operations,
  list_operations_core, list_revisions, list_revisions_core,
};
pub use search::{list_pages, list_pages_core, list_tree_pages, list_tree_pages_core};
pub use structure::{
  get_structure_version, get_structure_version_core, prune_recovery_data, prune_recovery_data_core,
};
pub use trash::{
  list_trashed_pages, list_trashed_pages_core, soft_delete_page, soft_delete_page_core,
};

pub(crate) use common::{now_iso, run, with_immediate_tx};
pub(crate) use page_update::{
  execute_page_update_plan_core, plan_page_update_core, PageUpdatePlan, SearchIndexAction,
  SearchPlanStrategy,
};
pub(crate) use pages_crud::get_page_including_trashed;

use common::{
  operation_columns, operation_row_to_record, page_columns, page_summary_columns,
  page_summary_columns_aliased, revision_columns, revision_row_to_snapshot, row_to_page,
  row_to_page_summary, PAGE_SUMMARY_COLUMNS, PAGE_SUMMARY_COLUMNS_ALIASED,
};
use hierarchy::{write_sibling_order, RestoreOverride};

#[cfg(test)]
mod tests;
