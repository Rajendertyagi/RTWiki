//! Canonical page types, DTOs and validation (Phase 3 task 1).
//!
//! Faithful port of the shared TypeScript contracts:
//! - `src/shared/contracts/pages.ts` (`Page`, `PageType`, request shapes)
//! - `src/shared/schemas/pages.ts` (`PAGE_TYPES`, create/update/convert/
//!   batch/move Zod schemas and their validation rules)
//! - `src/shared/schemas/note-identity.ts` (icon/colour allowlists — the
//!   single source; there is deliberately no SQL CHECK, migration 016)
//! - `src/shared/schemas/page-links.ts` (internal-link href helpers)
//! - `src/shared/schemas/page-move.ts` (move payloads)
//! - `src/shared/schemas/recovery.ts` (closed recovery value sets; types
//!   only this round — revision/operation *behaviour* is Round B service
//!   work on top of the repo cores in `repo.rs`)
//! - page limits from `src/shared/constants/index.ts`, defined once here.
//!
//! Length rules differ by site, exactly as in Bun. The title cap is a
//! Zod `.min/.max` rule, and Zod v4 counts Unicode code points (probed
//! against the installed build: 200 astral characters pass the 200 cap),
//! so [`validate_title`] counts `chars()`. Search-extraction caps are
//! plain JS `.length` checks in Bun and keep counting UTF-16 code units
//! through [`utf16_len`] — a different rule, deliberately not unified.
//!
//! UUID validation for DTOs mirrors the installed Zod `.uuid()` rule,
//! probed directly against the repo's Zod build: hyphenated 8-4-4-4-12
//! hex (case-insensitive) with version nibble `1`–`8`, variant nibble
//! `8`/`9`/`a`/`b`, plus the nil UUID. This is stricter than the loose
//! [`is_uuid`] predicate from `page-links.ts`, which gates only Markdown
//! wiki-link minting; both are kept, each where Bun keeps it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use thiserror::Error;
use ts_rs::TS;

// ---------------------------------------------------------------------------
// Central constants (single source of truth; `src/shared/constants/index.ts`)
// ---------------------------------------------------------------------------

mod error;
mod identity;
mod inputs;
mod links;
mod records;
mod recovery;
mod stored_json;
mod text;

pub use error::{PageError, PageResult};
pub use identity::{is_note_color, is_note_icon, is_page_type, NoteColor, NoteIcon, PageType};
pub use inputs::{
  BatchCreatePagesInput, BatchDeletePagesInput, BatchMovePageInput, BatchMovePagesInput,
  BatchRestorePagesInput, ConvertPageInput, CreatePageInput, PageMoveInput, UpdatePageInput,
};
pub use links::{
  build_internal_link_href, extract_page_links, find_link_context, parse_internal_link_href,
  RTWIKI_LINK_PREFIX,
};
pub use records::{
  BacklinkRef, ChildSnapshot, ListPagesOptions, MovePageResult, OperationRecord, Page,
  PageDocument, PageListResult, PageSummary, PruneResult, RevisionSnapshot, SiblingRef,
};
pub use recovery::{OperationKind, OperationStatus, RecoveryActor, RevisionCaptureKind};
pub use text::{is_schema_uuid, is_uuid, js_trim, truncate_utf16_boundary, utf16_len};

pub(crate) use stored_json::{parse_stored_json, release_stored_json};
pub(crate) use text::{first_utf16_units, last_utf16_units};

#[cfg(test)]
mod tests;

/// Largest page title, in Unicode code points (`MAX_PAGE_TITLE_LENGTH`;
/// Zod v4 string length — see the module docs).
pub const MAX_PAGE_TITLE_LENGTH: usize = 200;

/// The one shared 100,000-character text cap (`MAX_TEXT_SOURCE_CHARS`).
/// Search extraction caps one source at this (`SEARCH_EXTRACTION_MAX_CHARS`).
pub const MAX_TEXT_SOURCE_CHARS: usize = 100_000;

/// Largest number of pages `POST /api/pages/batch` may create (`MAX_BATCH_PAGES`).
pub const MAX_BATCH_PAGES: usize = 100;
/// Largest number of pages a batch-delete may trash (`MAX_BATCH_DELETE_PAGES`).
pub const MAX_BATCH_DELETE_PAGES: usize = 500;
/// Largest number of pages a batch-move may move (`MAX_BATCH_MOVE_PAGES`).
pub const MAX_BATCH_MOVE_PAGES: usize = 500;
/// Largest number of pages a batch-restore may restore (`MAX_BATCH_RESTORE_PAGES`).
pub const MAX_BATCH_RESTORE_PAGES: usize = 500;

/// Recovery retention window in days (`RECOVERY_RETENTION_DAYS`).
pub const RECOVERY_RETENTION_DAYS: i64 = 30;

/// Per-page revision cap used by the retention prune
/// (`MAX_PAGE_REVISIONS_PER_PAGE`).
pub const MAX_PAGE_REVISIONS_PER_PAGE: i64 = 10;

/// Marker prefixing a contained unknown block's preserved JSON payload
/// (`UNSUPPORTED_BLOCK_MARKER`). Search extraction never indexes it.
pub const UNSUPPORTED_BLOCK_MARKER: &str = "[unsupported block preserved below]";

/// Largest integer representable without precision loss in JavaScript IEEE-754
/// `number` (`Number.MAX_SAFE_INTEGER`, `2^53 - 1`).
///
/// Stage 2 (`WP-2-A`) intentional validation hardening: enforced on incoming
/// wire integers (`400`), outgoing page/revision/sibling/count integers, and
/// every `version` increment so Rust `i64` values exported to TypeScript as
/// `number` can never silently lose precision across JSON serialization.
pub const MAX_SAFE_JS_INT: i64 = 9_007_199_254_740_991;

/// Validates that an outgoing or stored integer fits within `[min, MAX_SAFE_JS_INT]`.
pub(crate) fn ensure_safe_js_int(value: i64, min: i64, field: &str) -> PageResult<i64> {
  if (min..=MAX_SAFE_JS_INT).contains(&value) {
    Ok(value)
  } else {
    Err(PageError::Database(
      crate::core::error::CoreError::IntegrityFailed(format!(
        "{field} value {value} is outside JavaScript safe-integer range ({min}..={MAX_SAFE_JS_INT})"
      )),
    ))
  }
}

/// Computes `current + 1` for a page `version` increment while refusing to
/// cross `MAX_SAFE_JS_INT`.
pub(crate) fn checked_next_version(current: i64) -> PageResult<i64> {
  ensure_safe_js_int(current, 1, "version")?;
  match current.checked_add(1) {
    Some(next) if next <= MAX_SAFE_JS_INT => Ok(next),
    _ => Err(PageError::Database(
      crate::core::error::CoreError::IntegrityFailed(format!(
        "page version {current} cannot increment within JavaScript safe-integer range (max {MAX_SAFE_JS_INT})"
      )),
    )),
  }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------
