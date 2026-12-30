//! Page HTTP routes (Phase 4 Rounds B–C) — port of
//! `src/server/routes/pages.ts` and `src/server/routes/recovery.ts`.
//!
//! HTTP/extractors only: every handler reads the body through the
//! shared Round A reader (`MAX_PAGE_JSON_BODY_BYTES`, 415/413/400
//! semantics), validates it at the route layer with Bun's Zod
//! first-issue messages (probed against the installed Zod build —
//! field-declaration order, unknown keys stripped, `version`'s
//! custom message for every invalid form), then calls the service.
//! No SQL and no Axum types below this layer; service errors map
//! through the one `page_error_response_with_logger` in `http/mod.rs`
//! (the state-less `page_error_response` remains only as the
//! `IntoResponse` fallback), with the
//! single per-route exception Bun itself makes (the trash-restore
//! route does not catch `RecoveryDataExpiredError`, so a corrupt
//! snapshot answers the generic 500 there — `pages.ts:827-829`).
//!
//! OpenAPI: the sixteen `ai-safe` operations Bun documents are
//! annotated with the exact capture `operationId`s, summaries,
//! descriptions, parameters and inline request-body schemas
//! (Phase 0 capture, committed fixture slices under
//! `tests/fixtures/`). The seven undocumented operations Bun
//! mounts without `describeRoute` (trash list, backlinks, links,
//! revision list/restore, permanent delete, recovery operations)
//! are mounted without utoipa annotations, exactly as Bun omits
//! them from `/openapi.json` — so no untagged route can enter the
//! derived AI manifest.
//!
//! `GET /api/pages/{id}/attachments` is owned by the attachments
//! slice (Phase 5 Round B): its handler lives in
//! `features/attachments/routes.rs` and is registered in
//! `pages_router` below, under Bun's mount.

use super::diagrams::{
  extract_diagrams, parse_diagram_index, update_diagram_source, DiagramEntry,
  VisualPageDiagramLanguage,
};
use super::models::{
  is_schema_uuid, utf16_len, BatchMovePageInput, ConvertPageInput, CreatePageInput,
  ListPagesOptions, NoteColor, NoteIcon, PageError, PageType, UpdatePageInput,
  MAX_BATCH_DELETE_PAGES, MAX_BATCH_MOVE_PAGES, MAX_BATCH_PAGES, MAX_BATCH_RESTORE_PAGES,
  MAX_PAGE_TITLE_LENGTH, MAX_SAFE_JS_INT, MAX_TEXT_SOURCE_CHARS,
};
use super::service::{self, RestorePageInput};
use crate::core::config::MAX_PAGE_JSON_BODY_BYTES;
use crate::core::error::{
  internal_error_response, json_error, json_error_with_code, not_found_response, ApiErrorCode,
};
use crate::core::state::AppState;
use crate::http::middleware::read_json_with_limit;
use crate::http::page_error_response_with_logger;
use crate::http::query::{is_integer, js_number, query_first};
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  routing::{delete, get, post},
  Json, Router,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use utoipa::openapi::{RefOr, Schema};

mod handlers_batch;
mod handlers_diagrams;
mod handlers_pages;
mod handlers_recovery;
mod router;
mod schemas;
mod validation;

pub use router::{pages_router, recovery_router};

pub(crate) use handlers_batch::{
  __path_batch_delete, __path_batch_move, __path_batch_restore, __path_create_pages_batch,
  batch_delete, batch_move, batch_restore, create_pages_batch,
};
pub(crate) use handlers_diagrams::{
  __path_get_diagram, __path_list_diagrams, __path_update_diagram, get_diagram, list_diagrams,
  update_diagram,
};
pub(crate) use handlers_pages::{
  __path_convert_page, __path_create_page, __path_delete_page, __path_duplicate_page,
  __path_get_page, __path_list_pages, __path_move_page, __path_restore_page, __path_update_page,
  convert_page, create_page, delete_page, duplicate_page, get_page, list_pages, list_tree,
  move_page, restore_page, update_page,
};
pub(crate) use handlers_recovery::{
  list_backlinks, list_links, list_operations, list_revisions, list_trash, permanent_delete,
  restore_revision,
};
pub(crate) use schemas::schema_from;
pub(crate) use validation::{
  body_object, check_title, enum_error, expected_string, json_int, read_page_body, received,
};

use schemas::*;
use validation::*;

#[cfg(test)]
mod tests;
