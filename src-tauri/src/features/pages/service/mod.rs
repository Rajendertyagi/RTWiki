//! Page service: business rules over the repository cores (Phase 3
//! tasks 3, 4, 5-service-part, 7-service-part, 8, 9-service-part, 10,
//! 11).
//!
//! Faithful port of `src/server/services/page-service.ts`. The split of
//! responsibilities is Bun's, preserved exactly:
//!
//! - **Repository** (`repo.rs`, Round A): storage mechanics — rows, CAS
//!   updates, sibling reindexing, search-row upserts, link rows,
//!   hierarchy walks, snapshot reads/writes.
//! - **Service** (this module): everything that needs a *decision*
//!   before SQL — content validation per type, searchable-text
//!   composition (`search_content_for_page` = extraction + attachment
//!   composition), revision capture and operation logging
//!   (`capture_revision_core` / `log_operation_core`), actor
//!   resolution, template resolution, batch normalisation/ordering,
//!   conversion pairs, and the backlink-snippet/backlink-count merges.
//!
//! Bun functions take a synchronous `Database`; the Rust split mirrors
//! Round A: `*_core` functions take `&mut Connection` and run inside
//! the caller's transaction on the DB worker thread, and the public
//! async wrappers submit one closure that runs `BEGIN IMMEDIATE` …
//! `COMMIT`/`ROLLBACK` with identical boundaries. Where Bun has no
//! transaction (reads, `duplicatePage`'s pre-read,
//! `reindexPagesReferencingAttachment`), none is opened here either.
//!
//! Recovery service logic lives here, not in a separate
//! `features/recovery/` slice: Bun keeps it in `page-service.ts`
//! (`restorePage`, `restorePages`, `pruneRecoveryData`,
//! `listPageRevisions`, `listRecoveryOperations`,
//! `latestPreDeleteRevisionId`, `permanentlyDeletePage`), and the
//! revision/operation storage cores already live in `pages/repo.rs`.
//! Splitting it out would create a second home for one capability;
//! Phase 4's recovery routes can still mount from this module.
//!
//! Errors are the typed [`PageError`] variants (Round A models plus
//! `PageValidation` / `RecoveryDataExpired` / `DiagramNotFound` /
//! `DiagramMalformed`); `rusqlite` internals never surface. No HTTP
//! types: Phase 4 maps variants to status and JSON.

use super::diagrams::{
  create_starter_visual_content, parse_diagram_index, parse_rich_content,
  parse_visual_page_content, update_diagram_source as update_diagram_source_content,
  VisualPageDiagramLanguage,
};
use super::models::{
  extract_page_links, find_link_context, js_trim, utf16_len, BatchMovePageInput, ChildSnapshot,
  ConvertPageInput, CreatePageInput, ListPagesOptions, MovePageResult, OperationKind,
  OperationRecord, OperationStatus, Page, PageError, PageListResult, PageResult, PageType,
  PruneResult, RecoveryActor, RevisionCaptureKind, RevisionSnapshot, UpdatePageInput,
  MAX_PAGE_REVISIONS_PER_PAGE, MAX_SAFE_JS_INT, MAX_TEXT_SOURCE_CHARS, RECOVERY_RETENTION_DAYS,
};
use super::repo::{
  self, CreatePageCoreArgs, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
  UpdatePageCoreFields,
};
use super::search::{compose_searchable_content, extract_searchable_content};
use crate::core::db::DbWorker;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::models;

mod attachments;
mod common;
mod content;
mod conversion;
mod diagrams;
mod hierarchy;
mod pages_crud;
mod queries;
mod restore;
mod revision_log;
mod validation;

pub use attachments::{
  attachment_ids_in_content, reindex_pages_referencing_attachment,
  reindex_pages_referencing_attachment_core, search_content_for_page_core,
};
pub use common::CONVERSION_LOSSY_WARNING;
pub use content::{
  attachment_id_from_url, create_empty_code_content, create_empty_html_content,
  create_empty_render_content, create_starter_markdown_content, parse_code_content,
  parse_file_content, parse_html_content, parse_markdown_page_content, parse_render_content,
  serialize_code_content, serialize_html_content, serialize_markdown_content,
  serialize_render_content, CodeContent, FileContent, HtmlContent, RenderContent,
  MARKDOWN_STARTER_SOURCE,
};
pub use conversion::{can_convert_page, convert_page, ConversionInfo, ConvertPageResult};
pub use diagrams::edit_diagram_source;
pub use hierarchy::{
  duplicate_page, move_page, move_pages, move_pages_with_options, soft_delete_page,
  soft_delete_pages,
};
pub use pages_crud::{
  create_page, create_page_core, create_pages_batch, get_page, get_page_or_throw,
  page_exists_including_trashed, update_page,
};
pub use queries::{
  latest_pre_delete_revision_id, list_backlinks, list_outgoing_links, list_page_revisions,
  list_pages, list_recovery_operations, list_trashed_pages, list_tree_pages,
  permanently_delete_page, prune_recovery_data, BacklinkEntry,
};
pub use restore::{
  restore_page, restore_page_from_latest_snapshot, restore_pages, RestorePageInput,
};
pub use revision_log::{capture_revision_core, log_operation_core};
pub use validation::is_visual_page_type;

pub(crate) use attachments::page_ids_referencing_attachment_core;
use common::*;
pub(crate) use diagrams::edit_diagram_source_raw_index;
use validation::*;
