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

// ---------------------------------------------------------------------------
// Central constants (single source of truth; `src/shared/constants/index.ts`)
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Service-layer error type for the pages slice (Phase 3 task 11).
///
/// Bun raises distinct classes (`HierarchyError`, `UnknownPageTypeError`,
/// `UnknownNoteIdentityError`, `PageVersionConflictError`, plus Zod
/// validation failures at the route); this enum is their single Rust
/// counterpart. `rusqlite` errors never surface directly: they arrive
/// wrapped in [`crate::core::error::CoreError`] under
/// [`PageError::Database`]. Phase 4 maps these variants to HTTP status
/// and JSON; the `Hierarchy` status codes (400/404/500) are preserved
/// verbatim from Bun so that mapping needs no second table.
#[derive(Debug, Error)]
pub enum PageError {
  /// A DTO violated a schema rule (title length, UUID shape, version
  /// floor, batch size, move position). Carries a human-readable reason.
  #[error("validation failed: {0}")]
  Validation(String),

  /// `getPageOrThrow` found no living page. Bun throws
  /// `Error("Page not found: <id>")`; the message is preserved.
  #[error("Page not found: {0}")]
  NotFound(String),

  /// A page type outside the shared union was supplied. Bun:
  /// `UnknownPageTypeError` with message `Unknown page type`.
  #[error("Unknown page type")]
  UnknownPageType(String),

  /// An icon/colour outside the shared allowlist was supplied. Bun:
  /// `UnknownNoteIdentityError` with message `Unknown note icon or colour`.
  #[error("Unknown note icon or colour")]
  UnknownNoteIdentity(String),

  /// Optimistic-lock rejection: the writer's expected version no longer
  /// matches the stored row. Bun: `PageVersionConflictError` (409 at the
  /// route). The message format is preserved verbatim.
  #[error("Page version conflict: write expected version {expected}, stored version is {actual}")]
  VersionConflict {
    /// The version the writer read.
    expected: i64,
    /// The version currently stored.
    actual: i64,
  },

  /// Hierarchy-rule violation raised inside a repository transaction.
  /// `status` is Bun's literal 400 | 404 | 500.
  #[error("{message}")]
  Hierarchy {
    /// Bun's exact message (e.g. `Cannot move a page into itself`).
    message: String,
    /// HTTP status the route layer answers (400, 404 or 500).
    status: u16,
  },

  /// The retention prune would leave an operation referencing a deleted
  /// revision. Bun throws `Error('Recovery prune would leave dangling
  /// revision references')` and the caller rolls the whole pass back.
  #[error("Recovery prune would leave dangling revision references")]
  PruneDanglingReferences,

  /// Bun `PageValidationError`: submitted content violates the canonical
  /// format for its page type, a template is unavailable, a conversion
  /// pair does not exist, or a recovery value is invalid (400 at the
  /// route). The message is preserved verbatim from Bun.
  #[error("{0}")]
  PageValidation(String),

  /// Bun `RecoveryDataExpiredError` (410 `recovery_data_expired` at the
  /// route): an undo targets a revision that no longer exists or has
  /// aged out of the retention window. No mutation has happened when
  /// this is raised.
  #[error("This change is too old to undo.")]
  RecoveryDataExpired,

  /// Targeted diagram edit addressed a diagram that does not exist
  /// (Bun `updateDiagramSource` reason `not_found`; 404 at the route).
  #[error("Diagram not found")]
  DiagramNotFound,

  /// Stored page content is malformed for diagram extraction/edit
  /// (Bun reason `malformed`; 422 at the route). Message preserved.
  #[error("{0}")]
  DiagramMalformed(String),

  /// Any core/database failure (SQLite, worker shutdown, …), wrapped so
  /// `rusqlite` types never leak as the public error type.
  #[error(transparent)]
  Database(#[from] crate::core::error::CoreError),
}

impl From<rusqlite::Error> for PageError {
  fn from(err: rusqlite::Error) -> Self {
    PageError::Database(crate::core::error::CoreError::Database(err))
  }
}

/// Result alias for pages-slice operations.
pub type PageResult<T> = std::result::Result<T, PageError>;

// ---------------------------------------------------------------------------
// String-length helpers (JavaScript semantics)
// ---------------------------------------------------------------------------

/// Length in UTF-16 code units — JavaScript `.length` (the search
/// extraction caps). Zod v4 string length counts code points instead;
/// see [`validate_title`].
pub fn utf16_len(s: &str) -> usize {
  s.encode_utf16().count()
}

/// True for the ECMAScript `\s` set (WhiteSpace + LineTerminator + BOM),
/// used by Bun's `/\s+/g` collapses and `String.prototype.trim`.
pub fn is_js_whitespace(c: char) -> bool {
  matches!(
    c,
    '\u{0009}'
      | '\u{000A}'
      | '\u{000B}'
      | '\u{000C}'
      | '\u{000D}'
      | '\u{0020}'
      | '\u{00A0}'
      | '\u{1680}'
      | '\u{2000}'..='\u{200A}'
      | '\u{2028}'
      | '\u{2029}'
      | '\u{202F}'
      | '\u{205F}'
      | '\u{3000}'
      | '\u{FEFF}'
  )
}

/// `String.prototype.trim` with the JS whitespace set.
pub fn js_trim(s: &str) -> &str {
  s.trim_matches(is_js_whitespace)
}

/// The last `max_units` UTF-16 code units of `s` (JS `.slice(-n)`).
/// A split surrogate pair decodes lossily to U+FFFD; JS would keep a lone
/// surrogate, which a Rust `String` cannot represent. Only reachable when
/// a cap boundary falls inside an astral character.
pub(crate) fn last_utf16_units(s: &str, max_units: usize) -> String {
  let units: Vec<u16> = s.encode_utf16().collect();
  if units.len() <= max_units {
    return s.to_string();
  }
  let tail = &units[units.len() - max_units..];
  String::from_utf16_lossy(tail)
}

// ---------------------------------------------------------------------------
// UUID predicates
// ---------------------------------------------------------------------------

fn is_hex_ascii(b: u8) -> bool {
  b.is_ascii_hexdigit()
}

/// Loose hyphenated-UUID shape from `page-links.ts` (`UUID_PATTERN`):
/// 8-4-4-4-12 hex, case-insensitive, any version/variant nibble. Gates
/// new Markdown wiki links only; stored hrefs use the looser 8+ rule in
/// [`parse_internal_link_href`].
pub fn is_uuid(value: &str) -> bool {
  let b = value.as_bytes();
  if b.len() != 36 {
    return false;
  }
  for (i, &ch) in b.iter().enumerate() {
    match i {
      8 | 13 | 18 | 23 => {
        if ch != b'-' {
          return false;
        }
      }
      _ => {
        if !is_hex_ascii(ch) {
          return false;
        }
      }
    }
  }
  true
}

/// The Zod `.uuid()` rule used by the page DTO schemas (probed against
/// the installed Zod 4.6.7 build with `z.uuid()`): loose shape plus
/// version nibble `1`–`8` and variant nibble `8`/`9`/`a`/`b`
/// (case-insensitive), or the nil UUID, or the max UUID
/// `ffffffff-ffff-ffff-ffff-ffffffffffff` (lowercase only — the
/// pattern's max alternative is a literal, so the uppercase form is
/// rejected, as probed). This matches the captured `UUID_PATTERN`.
pub fn is_schema_uuid(value: &str) -> bool {
  if value == "00000000-0000-0000-0000-000000000000"
    || value == "ffffffff-ffff-ffff-ffff-ffffffffffff"
  {
    return true;
  }
  if !is_uuid(value) {
    return false;
  }
  let b = value.as_bytes();
  let version_ok = matches!(b[14], b'1'..=b'8');
  let variant_ok = matches!(b[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B');
  version_ok && variant_ok
}

// ---------------------------------------------------------------------------
// PageType
// ---------------------------------------------------------------------------

/// Canonical page types (`PAGE_TYPES` in `schemas/pages.ts`, in order).
/// `mindmap` is deliberately absent: migration 010 rewrites surviving
/// rows to `diagram`, so a stored `mindmap` is corruption, not a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PageType {
  #[serde(rename = "rich")]
  Rich,
  #[serde(rename = "html")]
  Html,
  #[serde(rename = "diagram")]
  Diagram,
  #[serde(rename = "markdown")]
  Markdown,
  #[serde(rename = "code")]
  Code,
  #[serde(rename = "file")]
  File,
  #[serde(rename = "render")]
  Render,
}

impl Default for PageType {
  fn default() -> Self {
    PageType::Rich
  }
}

impl PageType {
  /// Every page type, in `PAGE_TYPES` order.
  pub const ALL: [PageType; 7] = [
    PageType::Rich,
    PageType::Html,
    PageType::Diagram,
    PageType::Markdown,
    PageType::Code,
    PageType::File,
    PageType::Render,
  ];

  /// The stored string (`rich`, `html`, …).
  pub fn as_str(&self) -> &'static str {
    match self {
      PageType::Rich => "rich",
      PageType::Html => "html",
      PageType::Diagram => "diagram",
      PageType::Markdown => "markdown",
      PageType::Code => "code",
      PageType::File => "file",
      PageType::Render => "render",
    }
  }

  /// Exact-match parse; `None` for anything outside the union. Mirrors
  /// the `isPageType` runtime guard.
  pub fn from_str_exact(value: &str) -> Option<PageType> {
    PageType::ALL.iter().copied().find(|t| t.as_str() == value)
  }

  /// [`PageType::from_str_exact`] as a typed error (Bun's
  /// `UnknownPageTypeError`).
  pub fn parse(value: &str) -> Result<PageType, PageError> {
    PageType::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownPageType(value.to_string()))
  }
}

/// Runtime guard mirroring `isPageType(value: unknown)`.
pub fn is_page_type(value: &str) -> bool {
  PageType::from_str_exact(value).is_some()
}

// ---------------------------------------------------------------------------
// Note identity (single source: `schemas/note-identity.ts`)
// ---------------------------------------------------------------------------

/// Per-page identity icons (`NOTE_ICONS`, in order). `NULL` in storage
/// means unset; there is no sentinel string and no SQL CHECK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteIcon {
  #[serde(rename = "note")]
  Note,
  #[serde(rename = "book")]
  Book,
  #[serde(rename = "star")]
  Star,
  #[serde(rename = "heart")]
  Heart,
  #[serde(rename = "idea")]
  Idea,
  #[serde(rename = "question")]
  Question,
  #[serde(rename = "warning")]
  Warning,
  #[serde(rename = "check")]
  Check,
  #[serde(rename = "code")]
  Code,
  #[serde(rename = "file")]
  File,
  #[serde(rename = "folder")]
  Folder,
  #[serde(rename = "calendar")]
  Calendar,
  #[serde(rename = "link")]
  Link,
  #[serde(rename = "photo")]
  Photo,
  #[serde(rename = "music")]
  Music,
  #[serde(rename = "rocket")]
  Rocket,
}

impl NoteIcon {
  /// Every icon, in `NOTE_ICONS` order.
  pub const ALL: [NoteIcon; 16] = [
    NoteIcon::Note,
    NoteIcon::Book,
    NoteIcon::Star,
    NoteIcon::Heart,
    NoteIcon::Idea,
    NoteIcon::Question,
    NoteIcon::Warning,
    NoteIcon::Check,
    NoteIcon::Code,
    NoteIcon::File,
    NoteIcon::Folder,
    NoteIcon::Calendar,
    NoteIcon::Link,
    NoteIcon::Photo,
    NoteIcon::Music,
    NoteIcon::Rocket,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      NoteIcon::Note => "note",
      NoteIcon::Book => "book",
      NoteIcon::Star => "star",
      NoteIcon::Heart => "heart",
      NoteIcon::Idea => "idea",
      NoteIcon::Question => "question",
      NoteIcon::Warning => "warning",
      NoteIcon::Check => "check",
      NoteIcon::Code => "code",
      NoteIcon::File => "file",
      NoteIcon::Folder => "folder",
      NoteIcon::Calendar => "calendar",
      NoteIcon::Link => "link",
      NoteIcon::Photo => "photo",
      NoteIcon::Music => "music",
      NoteIcon::Rocket => "rocket",
    }
  }

  /// Exact-match parse; `None` outside the allowlist (`isNoteIcon`).
  pub fn from_str_exact(value: &str) -> Option<NoteIcon> {
    NoteIcon::ALL.iter().copied().find(|i| i.as_str() == value)
  }

  /// [`NoteIcon::from_str_exact`] as a typed error (Bun's
  /// `UnknownNoteIdentityError`).
  pub fn parse(value: &str) -> Result<NoteIcon, PageError> {
    NoteIcon::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownNoteIdentity(value.to_string()))
  }
}

/// Runtime guard mirroring `isNoteIcon(value: unknown)`.
pub fn is_note_icon(value: &str) -> bool {
  NoteIcon::from_str_exact(value).is_some()
}

/// Per-page identity colours (`NOTE_COLORS`, in order): Mantine theme
/// colour names, not raw hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteColor {
  #[serde(rename = "gray")]
  Gray,
  #[serde(rename = "red")]
  Red,
  #[serde(rename = "pink")]
  Pink,
  #[serde(rename = "grape")]
  Grape,
  #[serde(rename = "violet")]
  Violet,
  #[serde(rename = "blue")]
  Blue,
  #[serde(rename = "cyan")]
  Cyan,
  #[serde(rename = "teal")]
  Teal,
  #[serde(rename = "green")]
  Green,
  #[serde(rename = "lime")]
  Lime,
  #[serde(rename = "yellow")]
  Yellow,
  #[serde(rename = "orange")]
  Orange,
}

impl NoteColor {
  /// Every colour, in `NOTE_COLORS` order.
  pub const ALL: [NoteColor; 12] = [
    NoteColor::Gray,
    NoteColor::Red,
    NoteColor::Pink,
    NoteColor::Grape,
    NoteColor::Violet,
    NoteColor::Blue,
    NoteColor::Cyan,
    NoteColor::Teal,
    NoteColor::Green,
    NoteColor::Lime,
    NoteColor::Yellow,
    NoteColor::Orange,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      NoteColor::Gray => "gray",
      NoteColor::Red => "red",
      NoteColor::Pink => "pink",
      NoteColor::Grape => "grape",
      NoteColor::Violet => "violet",
      NoteColor::Blue => "blue",
      NoteColor::Cyan => "cyan",
      NoteColor::Teal => "teal",
      NoteColor::Green => "green",
      NoteColor::Lime => "lime",
      NoteColor::Yellow => "yellow",
      NoteColor::Orange => "orange",
    }
  }

  /// Exact-match parse; `None` outside the allowlist (`isNoteColor`).
  pub fn from_str_exact(value: &str) -> Option<NoteColor> {
    NoteColor::ALL.iter().copied().find(|c| c.as_str() == value)
  }

  /// [`NoteColor::from_str_exact`] as a typed error (Bun's
  /// `UnknownNoteIdentityError`).
  pub fn parse(value: &str) -> Result<NoteColor, PageError> {
    NoteColor::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownNoteIdentity(value.to_string()))
  }
}

/// Runtime guard mirroring `isNoteColor(value: unknown)`.
pub fn is_note_color(value: &str) -> bool {
  NoteColor::from_str_exact(value).is_some()
}

// ---------------------------------------------------------------------------
// Recovery value sets (types only this round; `schemas/recovery.ts`)
// ---------------------------------------------------------------------------

/// The only operations recorded in `operation_log` — exactly eight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OperationKind {
  #[serde(rename = "page.update")]
  PageUpdate,
  #[serde(rename = "page.trash")]
  PageTrash,
  #[serde(rename = "page.restore")]
  PageRestore,
  #[serde(rename = "page.revision.restore")]
  PageRevisionRestore,
  #[serde(rename = "page.permanent_delete")]
  PagePermanentDelete,
  #[serde(rename = "attachment.trash")]
  AttachmentTrash,
  #[serde(rename = "attachment.restore")]
  AttachmentRestore,
  #[serde(rename = "attachment.permanent_delete")]
  AttachmentPermanentDelete,
}

impl OperationKind {
  /// Every operation kind, in `OperationKind` tuple order.
  pub const ALL: [OperationKind; 8] = [
    OperationKind::PageUpdate,
    OperationKind::PageTrash,
    OperationKind::PageRestore,
    OperationKind::PageRevisionRestore,
    OperationKind::PagePermanentDelete,
    OperationKind::AttachmentTrash,
    OperationKind::AttachmentRestore,
    OperationKind::AttachmentPermanentDelete,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      OperationKind::PageUpdate => "page.update",
      OperationKind::PageTrash => "page.trash",
      OperationKind::PageRestore => "page.restore",
      OperationKind::PageRevisionRestore => "page.revision.restore",
      OperationKind::PagePermanentDelete => "page.permanent_delete",
      OperationKind::AttachmentTrash => "attachment.trash",
      OperationKind::AttachmentRestore => "attachment.restore",
      OperationKind::AttachmentPermanentDelete => "attachment.permanent_delete",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<OperationKind> {
    OperationKind::ALL
      .iter()
      .copied()
      .find(|k| k.as_str() == value)
  }
}

/// A log row exists only for a committed operation; there is no pending state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OperationStatus {
  #[serde(rename = "committed")]
  Committed,
}

impl OperationStatus {
  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    "committed"
  }

  /// Exact-match parse; `None` for anything else.
  pub fn from_str_exact(value: &str) -> Option<OperationStatus> {
    if value == "committed" {
      Some(OperationStatus::Committed)
    } else {
      None
    }
  }
}

/// Who initiated a recovery operation or captured a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecoveryActor {
  #[serde(rename = "local-client")]
  LocalClient,
  #[serde(rename = "system")]
  System,
  #[serde(rename = "ai")]
  Ai,
}

impl RecoveryActor {
  /// Every actor, in `RecoveryActor` tuple order.
  pub const ALL: [RecoveryActor; 3] = [
    RecoveryActor::LocalClient,
    RecoveryActor::System,
    RecoveryActor::Ai,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      RecoveryActor::LocalClient => "local-client",
      RecoveryActor::System => "system",
      RecoveryActor::Ai => "ai",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<RecoveryActor> {
    RecoveryActor::ALL
      .iter()
      .copied()
      .find(|a| a.as_str() == value)
  }
}

/// When a revision was captured: before an update, before a soft delete,
/// or before a restore. There is deliberately no `before_import` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RevisionCaptureKind {
  #[serde(rename = "before_update")]
  BeforeUpdate,
  #[serde(rename = "before_soft_delete")]
  BeforeSoftDelete,
  #[serde(rename = "before_restore")]
  BeforeRestore,
}

impl RevisionCaptureKind {
  /// Every capture kind, in `RevisionCaptureKind` tuple order.
  pub const ALL: [RevisionCaptureKind; 3] = [
    RevisionCaptureKind::BeforeUpdate,
    RevisionCaptureKind::BeforeSoftDelete,
    RevisionCaptureKind::BeforeRestore,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      RevisionCaptureKind::BeforeUpdate => "before_update",
      RevisionCaptureKind::BeforeSoftDelete => "before_soft_delete",
      RevisionCaptureKind::BeforeRestore => "before_restore",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<RevisionCaptureKind> {
    RevisionCaptureKind::ALL
      .iter()
      .copied()
      .find(|k| k.as_str() == value)
  }
}

// ---------------------------------------------------------------------------
// Page record and repository transfer types
// ---------------------------------------------------------------------------

/// One page row, mirroring the `pages` table columns (migrations
/// 001–003, 015–017) and Bun's `Page` DTO (`contracts/pages.ts`).
///
/// Two deliberate additions over the Bun DTO, both required by the
/// repository contract: `structure_version` (Bun reads it through the
/// separate `getStructureVersion` query; the Rust record carries it so a
/// single read is complete — it is skipped in JSON serialisation, where
/// Bun's DTO omits it) and `backlink_count` (Bun populates it only in
/// the service's list merge; repo reads leave it `None`, Round B fills
/// it). Timestamps are ISO-8601 UTC strings exactly as Bun stores them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
  pub id: String,
  pub title: String,
  pub content: String,
  pub page_type: PageType,
  /// Parent page id; `None` for root pages.
  pub parent_id: Option<String>,
  /// Zero-based position among living siblings.
  pub position: i64,
  pub created_at: String,
  pub updated_at: String,
  /// Soft-delete timestamp; `None` while living.
  pub deleted_at: Option<String>,
  /// Optimistic-lock version; starts at 1 on create.
  pub version: i64,
  /// Structural counter: increments only when `parent_id` or `position`
  /// changes, never on content edits. Not part of Bun's JSON DTO.
  #[serde(skip)]
  pub structure_version: i64,
  /// Per-page identity icon; `None` means "use the page-type default".
  pub icon: Option<NoteIcon>,
  /// Per-page identity colour (a Mantine token); `None` likewise.
  pub color: Option<NoteColor>,
  /// True when this page is a user-defined template.
  pub is_template: bool,
  /// True when this page is a reusable snippet fragment.
  pub is_snippet: bool,
  /// Living pages linking to this page; populated only by the service
  /// list merge (Round B). Absent on single-page DTOs; treat as 0.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub backlink_count: Option<i64>,
}

/// One direct child as recorded in a deletion snapshot. Serialises with
/// Bun's exact JSON keys/order (`id`, `parent_id`, `position`,
/// `structure_version`) because snapshots are stored as JSON text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildSnapshot {
  pub id: String,
  pub parent_id: String,
  pub position: i64,
  pub structure_version: i64,
}

/// A complete pre-mutation page snapshot, stored in `page_revisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionSnapshot {
  pub id: String,
  pub page_id: String,
  pub version: i64,
  pub title: String,
  pub content: String,
  pub page_type: PageType,
  pub parent_id: Option<String>,
  pub position: i64,
  pub search_content: Option<String>,
  pub children_snapshot: Option<String>,
  pub links_snapshot: Option<String>,
  pub capture_kind: RevisionCaptureKind,
  pub actor: Option<RecoveryActor>,
  pub captured_at: String,
  /// The page's ORIGINAL creation time, preserved verbatim on restore.
  pub created_at: String,
  /// Per-page identity captured alongside title/content; `None` = unset.
  pub icon: Option<NoteIcon>,
  pub color: Option<NoteColor>,
  /// Template/snippet marking captured alongside title/content.
  pub is_template: bool,
  pub is_snippet: bool,
}

/// A committed recovery operation, stored in `operation_log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRecord {
  pub id: String,
  pub operation_kind: OperationKind,
  pub target_page_id: Option<String>,
  pub target_attachment_id: Option<String>,
  pub before_revision_id: Option<String>,
  pub after_revision_id: Option<String>,
  pub actor: Option<RecoveryActor>,
  pub status: OperationStatus,
  pub created_at: String,
}

/// Outcome of one retention prune pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PruneResult {
  pub operations_deleted: i64,
  pub revisions_deleted: i64,
}

/// A living sibling reference (`SiblingRef`): id + position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiblingRef {
  pub id: String,
  pub position: i64,
}

/// Result of a hierarchy move (`MovePageResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovePageResult {
  pub page: Page,
  pub origin_parent_id: Option<String>,
  pub origin_siblings: Vec<SiblingRef>,
  pub destination_parent_id: Option<String>,
  pub destination_siblings: Vec<SiblingRef>,
}

/// One backlink/outgoing-link row (`listBacklinks`/`listOutgoingLinks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklinkRef {
  pub id: String,
  pub title: String,
  pub updated_at: String,
}

/// A page list plus its unpaginated total (`listPages`/`listTrashedPages`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageListResult {
  pub pages: Vec<Page>,
  pub total: i64,
}

/// Options for `listPages` (repo level; the service adds backlink counts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPagesOptions {
  /// Substring search over `search_index` title/content; `None` or
  /// whitespace-only means the plain (non-search) branch, as in Bun.
  pub search: Option<String>,
  /// Page size; Bun defaults to 50.
  pub limit: i64,
  /// Zero-based offset; Bun defaults to 0.
  pub offset: i64,
  /// When true, only user-template pages (`is_template = 1`).
  pub template: bool,
  /// When true, only snippet pages (`is_snippet = 1`).
  pub snippet: bool,
}

impl Default for ListPagesOptions {
  fn default() -> Self {
    Self {
      search: None,
      limit: 50,
      offset: 0,
      template: false,
      snippet: false,
    }
  }
}

// ---------------------------------------------------------------------------
// DTOs with schema-level validation (`schemas/pages.ts`, `page-move.ts`)
// ---------------------------------------------------------------------------

fn validate_title(title: &str) -> Result<(), PageError> {
  // Zod v4 counts code points here (probed Round B/C: 200 astral
  // characters pass), unlike the JS `.length` caps in search extraction.
  let len = title.chars().count();
  if len < 1 || len > MAX_PAGE_TITLE_LENGTH {
    return Err(PageError::Validation(format!(
      "title must be between 1 and {MAX_PAGE_TITLE_LENGTH} characters"
    )));
  }
  Ok(())
}

fn validate_optional_uuid(value: &Option<String>, field: &str) -> Result<(), PageError> {
  if let Some(v) = value {
    if !is_schema_uuid(v) {
      return Err(PageError::Validation(format!(
        "{field} must be a valid UUID"
      )));
    }
  }
  Ok(())
}

fn validate_version(version: i64) -> Result<(), PageError> {
  if version < 1 {
    // Bun's Zod schema carries this exact message for a missing/invalid
    // version token; the Rust type makes "missing" unrepresentable, so
    // out-of-range values reuse it.
    return Err(PageError::Validation(
      "A page version is required: reload the page and try again".to_string(),
    ));
  }
  Ok(())
}

/// `CreatePageSchema`: title 1–200, `pageType` defaults to `rich`,
/// `content` defaults to `''`, optional parent (UUID), optional identity,
/// optional template source (UUID), optional template/snippet flags.
/// Existence/trash/flag checks for `parent_id`/`template_id` happen
/// inside the creation transaction (service layer, Round B), not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePageInput {
  pub title: String,
  #[serde(default)]
  pub page_type: PageType,
  #[serde(default)]
  pub content: String,
  /// Optional parent; omitted/NULL creates a root page.
  #[serde(default)]
  pub parent_id: Option<String>,
  /// Optional per-page icon; omitted/NULL leaves it unset.
  #[serde(default)]
  pub icon: Option<NoteIcon>,
  /// Optional per-page colour; omitted/NULL leaves it unset.
  #[serde(default)]
  pub color: Option<NoteColor>,
  /// Optional user-template page to copy verbatim on create (ADR-037).
  #[serde(default)]
  pub template_id: Option<String>,
  /// Marks the new page as a user-defined template.
  #[serde(default)]
  pub is_template: Option<bool>,
  /// Marks the new page as a snippet.
  #[serde(default)]
  pub is_snippet: Option<bool>,
}

impl CreatePageInput {
  /// Schema-level validation (title length, UUID shapes). Enum fields
  /// are valid by construction in Rust; their string-level guards are
  /// [`is_page_type`]/[`is_note_icon`]/[`is_note_color`] for untyped
  /// boundaries (Phase 4 JSON).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_title(&self.title)?;
    validate_optional_uuid(&self.parent_id, "parentId")?;
    validate_optional_uuid(&self.template_id, "templateId")?;
    Ok(())
  }
}

/// Deserializes a double-option field (`Option<Option<T>>`) preserving the
/// three-way distinction plain serde collapses: an omitted key never reaches
/// this function (the field's `#[serde(default)]` yields the outer `None`,
/// "untouched"), a present JSON `null` yields `Some(None)` ("clear"), and a
/// present value yields `Some(Some(v))` ("set"). Bun's Zod schema
/// (`icon: NoteIconSchema.nullable().optional()`) makes exactly this
/// distinction, and the update service relies on it.
fn deserialize_double_option<'de, D, T>(
  deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
  D: serde::Deserializer<'de>,
  T: Deserialize<'de>,
{
  let inner = Option::<T>::deserialize(deserializer)?;
  Ok(Some(inner))
}

/// `UpdatePageSchema`: optional title/content, REQUIRED optimistic-lock
/// `version` (int ≥ 1, never defaulted), optional identity where `null`
/// clears and omitted leaves untouched, optional template/snippet flags.
/// `pageType` and hierarchy are deliberately absent — type changes go
/// through conversion and moves through the move endpoint (Round B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePageInput {
  #[serde(default)]
  pub title: Option<String>,
  #[serde(default)]
  pub content: Option<String>,
  /// The page version the writer last read. Required.
  pub version: i64,
  /// `None` (omitted) leaves untouched; `Some(None)` (JSON null) clears.
  #[serde(default, deserialize_with = "deserialize_double_option")]
  pub icon: Option<Option<NoteIcon>>,
  /// `None` (omitted) leaves untouched; `Some(None)` (JSON null) clears.
  #[serde(default, deserialize_with = "deserialize_double_option")]
  pub color: Option<Option<NoteColor>>,
  #[serde(default)]
  pub is_template: Option<bool>,
  #[serde(default)]
  pub is_snippet: Option<bool>,
}

impl UpdatePageInput {
  /// Schema-level validation (title length when present, version ≥ 1).
  pub fn validate(&self) -> Result<(), PageError> {
    if let Some(title) = &self.title {
      validate_title(title)?;
    }
    validate_version(self.version)
  }

  /// True when no field would change (Bun's service no-op check).
  pub fn is_noop(&self) -> bool {
    self.title.is_none()
      && self.content.is_none()
      && self.icon.is_none()
      && self.color.is_none()
      && self.is_template.is_none()
      && self.is_snippet.is_none()
  }
}

/// `ConvertPageSchema`: target type plus the version-checked token.
/// The allowed source/target pairs are owned by the service (Round B),
/// not by this schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPageInput {
  pub target_type: PageType,
  pub expected_version: i64,
}

impl ConvertPageInput {
  /// Schema-level validation (expected version ≥ 1).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_version(self.expected_version)
  }
}

/// `PageMoveSchema`: `newParentId` (UUID or null, required key) and
/// `newPosition` (final zero-based index after removal from origin;
/// oversized values clamp in the repository, negative/non-integer are
/// rejected here).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageMoveInput {
  /// Destination parent; `None` (JSON null) moves to the root level.
  pub new_parent_id: Option<String>,
  pub new_position: i64,
}

impl PageMoveInput {
  /// Schema-level validation (parent UUID when present, position ≥ 0).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_optional_uuid(&self.new_parent_id, "newParentId")?;
    if self.new_position < 0 {
      return Err(PageError::Validation(
        "newPosition must be greater than or equal to 0".to_string(),
      ));
    }
    Ok(())
  }
}

/// `BatchCreatePagesSchema`: 1–[`MAX_BATCH_PAGES`] items, each validated
/// with the very same rules as single create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchCreatePagesInput {
  pub pages: Vec<CreatePageInput>,
}

impl BatchCreatePagesInput {
  /// Count ceiling plus per-item validation.
  pub fn validate(&self) -> Result<(), PageError> {
    if self.pages.is_empty() || self.pages.len() > MAX_BATCH_PAGES {
      return Err(PageError::Validation(format!(
        "pages must contain between 1 and {MAX_BATCH_PAGES} items"
      )));
    }
    for page in &self.pages {
      page.validate()?;
    }
    Ok(())
  }
}

/// `BatchDeletePagesSchema`: 1–[`MAX_BATCH_DELETE_PAGES`] UUIDs.
/// Unknown/already-trashed ids are a service concern (skipped), not
/// schema validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDeletePagesInput {
  pub ids: Vec<String>,
}

impl BatchDeletePagesInput {
  /// Count ceiling plus per-id UUID validation.
  pub fn validate(&self) -> Result<(), PageError> {
    validate_id_list(&self.ids, MAX_BATCH_DELETE_PAGES, "ids")
  }
}

/// `BatchRestorePagesSchema`: 1–[`MAX_BATCH_RESTORE_PAGES`] UUIDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRestorePagesInput {
  pub ids: Vec<String>,
}

impl BatchRestorePagesInput {
  /// Count ceiling plus per-id UUID validation.
  pub fn validate(&self) -> Result<(), PageError> {
    validate_id_list(&self.ids, MAX_BATCH_RESTORE_PAGES, "ids")
  }
}

fn validate_id_list(ids: &[String], max: usize, field: &str) -> Result<(), PageError> {
  if ids.is_empty() || ids.len() > max {
    return Err(PageError::Validation(format!(
      "{field} must contain between 1 and {max} items"
    )));
  }
  for id in ids {
    if !is_schema_uuid(id) {
      return Err(PageError::Validation(format!(
        "{field} entries must be valid UUIDs"
      )));
    }
  }
  Ok(())
}

/// One item of `BatchMovePagesSchema`: a single move plus its page id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchMovePageInput {
  pub id: String,
  pub new_parent_id: Option<String>,
  pub new_position: i64,
}

impl BatchMovePageInput {
  /// Schema-level validation (page/parent UUIDs, position ≥ 0).
  pub fn validate(&self) -> Result<(), PageError> {
    if !is_schema_uuid(&self.id) {
      return Err(PageError::Validation(
        "id must be a valid UUID".to_string(),
      ));
    }
    PageMoveInput {
      new_parent_id: self.new_parent_id.clone(),
      new_position: self.new_position,
    }
    .validate()
  }
}

/// `BatchMovePagesSchema`: 1–[`MAX_BATCH_MOVE_PAGES`] moves committed in
/// ONE transaction by the service (Round B); all-or-nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchMovePagesInput {
  pub moves: Vec<BatchMovePageInput>,
}

impl BatchMovePagesInput {
  /// Count ceiling plus per-item validation.
  pub fn validate(&self) -> Result<(), PageError> {
    if self.moves.is_empty() || self.moves.len() > MAX_BATCH_MOVE_PAGES {
      return Err(PageError::Validation(format!(
        "moves must contain between 1 and {MAX_BATCH_MOVE_PAGES} items"
      )));
    }
    for mv in &self.moves {
      mv.validate()?;
    }
    Ok(())
  }
}

// ---------------------------------------------------------------------------
// Internal page links (`schemas/page-links.ts`)
// ---------------------------------------------------------------------------

/// App-owned relative URL prefix for internal links. A hash-style
/// relative URL is chosen over a custom scheme because the editor
/// (TipTap-based) strips unknown protocols from link marks.
pub const RTWIKI_LINK_PREFIX: &str = "#/page/";

/// Extracts the target page ID from an internal link href, or `None`.
/// Deliberately loose (any id of 8+ UTF-16 units): stored rich-editor
/// links depend on that tolerance.
pub fn parse_internal_link_href(href: &str) -> Option<String> {
  let id = href.strip_prefix(RTWIKI_LINK_PREFIX)?;
  if utf16_len(id) >= 8 {
    Some(id.to_string())
  } else {
    None
  }
}

/// Builds the internal-link href for a page id.
pub fn build_internal_link_href(page_id: &str) -> String {
  format!("{RTWIKI_LINK_PREFIX}{page_id}")
}

/// Parses stored page JSON for the link/search walks.
///
/// Hand-written iterative parser (explicit frame stack, no call
/// recursion at any depth). serde_json's deserializer is recursive
/// descent — its `unbounded_depth` feature only lifts the depth
/// *check*, so a 100,000-deep stored document (which Bun's
/// `JSON.parse` accepts and the search walk then depth-caps) would
/// overflow the stack inside the parser. This parser accepts exactly
/// the JSON grammar `JSON.parse` accepts for the shapes stored pages
/// contain — objects, arrays, strings with escapes, numbers,
/// true/false/null, JSON whitespace only, trailing content rejected —
/// and returns `None` on malformed input (Bun's
/// total-on-malformed contract). Lone UTF-16 surrogates in `\u`
/// escapes decode to U+FFFD (JS would keep a lone surrogate, which a
/// Rust `String` cannot represent; unreachable in editor-produced
/// content). The walks consuming the tree are depth-capped or
/// iterative, and [`release_stored_json`] dismantles deep trees
/// without recursive drop, so no depth of stored JSON can overflow
/// the stack anywhere in extraction.
pub(crate) fn parse_stored_json(stored: &str) -> Option<Value> {
  parse_json_iterative(stored)
}

/// One in-progress container on the iterative parser's stack.
enum JsonFrame {
  Array(Vec<Value>),
  /// Completed pairs plus the pending key awaiting its value.
  Object(Vec<(String, Value)>, Option<String>),
}

fn json_skip_ws(b: &[u8], i: &mut usize) {
  while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
    *i += 1;
  }
}

fn json_parse_hex4(b: &[u8], start: usize) -> Option<u32> {
  if start + 4 > b.len() {
    return None;
  }
  let mut value: u32 = 0;
  for &digit in &b[start..start + 4] {
    let d = (digit as char).to_digit(16)?;
    value = value * 16 + d;
  }
  Some(value)
}

/// Parses a JSON string at `b[*i] == '"'`, advancing past the closing
/// quote. Rejects unescaped control characters and invalid escapes.
fn json_parse_string(s: &str, b: &[u8], i: &mut usize) -> Option<String> {
  *i += 1; // opening quote
  let mut out = String::new();
  let mut seg_start = *i;
  loop {
    if *i >= b.len() {
      return None;
    }
    match b[*i] {
      b'"' => {
        out.push_str(&s[seg_start..*i]);
        *i += 1;
        return Some(out);
      }
      b'\\' => {
        out.push_str(&s[seg_start..*i]);
        *i += 1; // at the escape character
        if *i >= b.len() {
          return None;
        }
        match b[*i] {
          b'"' => {
            out.push('"');
            *i += 1;
          }
          b'\\' => {
            out.push('\\');
            *i += 1;
          }
          b'/' => {
            out.push('/');
            *i += 1;
          }
          b'b' => {
            out.push('\u{0008}');
            *i += 1;
          }
          b'f' => {
            out.push('\u{000C}');
            *i += 1;
          }
          b'n' => {
            out.push('\n');
            *i += 1;
          }
          b'r' => {
            out.push('\r');
            *i += 1;
          }
          b't' => {
            out.push('\t');
            *i += 1;
          }
          b'u' => {
            let hi = json_parse_hex4(b, *i + 1)?;
            *i += 5; // past 'u' and its four hex digits
            if (0xD800..0xDC00).contains(&hi) {
              // High surrogate: combine with a following \uDC00-\uDFFF.
              let low = if *i + 1 < b.len() && b[*i] == b'\\' && b[*i + 1] == b'u' {
                json_parse_hex4(b, *i + 2).filter(|lo| (0xDC00..0xE000).contains(lo))
              } else {
                None
              };
              match low {
                Some(lo) => {
                  let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                  out.push(char::from_u32(cp)?);
                  *i += 6;
                }
                None => out.push('\u{FFFD}'),
              }
            } else if (0xDC00..0xE000).contains(&hi) {
              out.push('\u{FFFD}'); // lone low surrogate
            } else {
              out.push(char::from_u32(hi)?);
            }
          }
          _ => return None,
        }
        seg_start = *i;
      }
      0x00..=0x1F => return None,
      _ => {
        *i += 1;
      }
    }
  }
}

/// Parses a JSON number token at `b[*i]`, strictly per grammar
/// (`-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?`).
fn json_parse_number(b: &[u8], i: &mut usize) -> Option<Value> {
  let start = *i;
  if *i < b.len() && b[*i] == b'-' {
    *i += 1;
  }
  if *i >= b.len() {
    return None;
  }
  match b[*i] {
    b'0' => {
      *i += 1;
    }
    b'1'..=b'9' => {
      while *i < b.len() && b[*i].is_ascii_digit() {
        *i += 1;
      }
    }
    _ => return None,
  }
  if *i < b.len() && b[*i] == b'.' {
    *i += 1;
    if *i >= b.len() || !b[*i].is_ascii_digit() {
      return None;
    }
    while *i < b.len() && b[*i].is_ascii_digit() {
      *i += 1;
    }
  }
  if *i < b.len() && (b[*i] == b'e' || b[*i] == b'E') {
    *i += 1;
    if *i < b.len() && (b[*i] == b'+' || b[*i] == b'-') {
      *i += 1;
    }
    if *i >= b.len() || !b[*i].is_ascii_digit() {
      return None;
    }
    while *i < b.len() && b[*i].is_ascii_digit() {
      *i += 1;
    }
  }
  let token = std::str::from_utf8(&b[start..*i]).ok()?;
  token.parse::<serde_json::Number>().ok().map(Value::Number)
}

/// Attaches a completed value to the innermost open container (or as
/// the root). Object attachment consumes the pending key.
fn json_attach(
  stack: &mut Vec<JsonFrame>,
  root: &mut Option<Value>,
  value: Value,
) -> Option<()> {
  match stack.last_mut() {
    None => {
      *root = Some(value);
      Some(())
    }
    Some(JsonFrame::Array(items)) => {
      items.push(value);
      Some(())
    }
    Some(JsonFrame::Object(pairs, pending)) => {
      let key = pending.take()?;
      pairs.push((key, value));
      Some(())
    }
  }
}

fn parse_json_iterative(s: &str) -> Option<Value> {
  let b = s.as_bytes();
  let mut i = 0usize;
  let mut stack: Vec<JsonFrame> = Vec::new();
  let mut root: Option<Value> = None;

  loop {
    json_skip_ws(b, &mut i);
    if root.is_some() {
      break;
    }

    // Object key context: innermost object awaits a key.
    if matches!(stack.last(), Some(JsonFrame::Object(_, None))) {
      if i >= b.len() || b[i] != b'"' {
        return None;
      }
      let key = json_parse_string(s, b, &mut i)?;
      json_skip_ws(b, &mut i);
      if i >= b.len() || b[i] != b':' {
        return None;
      }
      i += 1;
      if let Some(JsonFrame::Object(_, pending)) = stack.last_mut() {
        *pending = Some(key);
      }
      continue;
    }

    // Value context: root, array element, or object value after ':'.
    if i >= b.len() {
      return None;
    }
    let completed: Value = match b[i] {
      b'[' => {
        i += 1;
        json_skip_ws(b, &mut i);
        if i < b.len() && b[i] == b']' {
          i += 1;
          Value::Array(Vec::new())
        } else {
          stack.push(JsonFrame::Array(Vec::new()));
          continue;
        }
      }
      b'{' => {
        i += 1;
        json_skip_ws(b, &mut i);
        if i < b.len() && b[i] == b'}' {
          i += 1;
          Value::Object(serde_json::Map::new())
        } else {
          stack.push(JsonFrame::Object(Vec::new(), None));
          continue;
        }
      }
      b'"' => Value::String(json_parse_string(s, b, &mut i)?),
      b't' => {
        if !b[i..].starts_with(b"true") {
          return None;
        }
        i += 4;
        Value::Bool(true)
      }
      b'f' => {
        if !b[i..].starts_with(b"false") {
          return None;
        }
        i += 5;
        Value::Bool(false)
      }
      b'n' => {
        if !b[i..].starts_with(b"null") {
          return None;
        }
        i += 4;
        Value::Null
      }
      b'-' | b'0'..=b'9' => json_parse_number(b, &mut i)?,
      _ => return None,
    };
    json_attach(&mut stack, &mut root, completed)?;
    if root.is_some() {
      break;
    }

    // After a completed element: comma (next element/key) or the
    // container's closer. A closer completes the container into its
    // parent, which is itself a completed element — so closers loop
    // here until a comma or the root ends the phase.
    'phase2: loop {
      if root.is_some() {
        break 'phase2;
      }
      json_skip_ws(b, &mut i);
      if i >= b.len() {
        return None;
      }
      match stack.last() {
        Some(JsonFrame::Array(_)) => {
          if b[i] == b',' {
            i += 1;
            break 'phase2;
          }
          if b[i] == b']' {
            i += 1;
            if let Some(JsonFrame::Array(items)) = stack.pop() {
              json_attach(&mut stack, &mut root, Value::Array(items))?;
              continue 'phase2;
            }
            return None;
          }
          return None;
        }
        Some(JsonFrame::Object(_, pending)) => {
          if pending.is_some() {
            return None;
          }
          if b[i] == b',' {
            i += 1;
            break 'phase2;
          }
          if b[i] == b'}' {
            i += 1;
            if let Some(JsonFrame::Object(pairs, _)) = stack.pop() {
              let object: serde_json::Map<String, Value> = pairs.into_iter().collect();
              json_attach(&mut stack, &mut root, Value::Object(object))?;
              continue 'phase2;
            }
            return None;
          }
          return None;
        }
        None => return None,
      }
    }
  }

  json_skip_ws(b, &mut i);
  if i != b.len() {
    return None;
  }
  root
}

/// Releases a parsed stored-JSON tree without recursive drop: children
/// are moved onto an explicit stack level by level, so each `Value` is
/// dropped only once emptied. A plain recursive `drop` of a
/// 100,000-deep tree would overflow the stack; this cannot.
pub(crate) fn release_stored_json(value: Value) {
  let mut stack = vec![value];
  while let Some(current) = stack.pop() {
    match current {
      Value::Array(items) => {
        for item in items {
          stack.push(item);
        }
      }
      Value::Object(map) => {
        for (_, val) in map {
          stack.push(val);
        }
      }
      _ => {}
    }
  }
}

/// Extracts every internal link target from a canonical Rich Note
/// document. Only real link marks are indexed — plain text resembling a
/// link, external URLs, and preservation payloads (plain strings inside
/// code blocks, never link marks) can never produce entries. Total on
/// malformed input: returns an empty vec. Only a top-level JSON array
/// is accepted (unlike rich search extraction, which also accepts the
/// `{blocks}` object form) — preserved exactly from Bun.
///
/// The walk is an explicit-stack DFS in Bun's pre-order (node, then its
/// `content` subtree, then its `children` subtree), deduplicated in
/// first-seen order like Bun's `Set`. Table cells are *not* walked:
/// Bun's `collectLinks` follows only `content`/`children` arrays, and a
/// table's `content` is an object, so links inside cells are not
/// indexed. Preserved, not "fixed".
pub fn extract_page_links(stored_content: &str) -> Vec<String> {
  let Some(data) = parse_stored_json(stored_content) else {
    return Vec::new();
  };
  let Some(blocks) = data.as_array() else {
    release_stored_json(data);
    return Vec::new();
  };
  let mut out: Vec<String> = Vec::new();
  let mut seen: HashSet<String> = HashSet::new();
  let mut stack: Vec<&Value> = blocks.iter().rev().collect();
  while let Some(node) = stack.pop() {
    let Some(obj) = node.as_object() else {
      continue;
    };
    if obj.get("type").and_then(Value::as_str) == Some("link") {
      if let Some(href) = obj.get("href").and_then(Value::as_str) {
        if let Some(id) = parse_internal_link_href(href) {
          if seen.insert(id.clone()) {
            out.push(id);
          }
        }
      }
    }
    // Children pushed first so the content subtree pops (and completes)
    // before the children subtree, matching Bun's recursion order.
    if let Some(children) = obj.get("children").and_then(Value::as_array) {
      for child in children.iter().rev() {
        stack.push(child);
      }
    }
    if let Some(content) = obj.get("content").and_then(Value::as_array) {
      for item in content.iter().rev() {
        stack.push(item);
      }
    }
  }
  release_stored_json(data);
  out
}

/// Finds the first occurrence of a link to `target_id` and returns a
/// short readable snippet of surrounding inline text (the link's own
/// words plus neighbouring text, buffer capped at the last 120 UTF-16
/// units per Bun's `.slice(-120)`). Returns `None` when the document
/// does not link the target. Ported from `findLinkContext`, including
/// its per-array buffer reset and JS trim.
///
/// Deviation (pathological depth only): Bun recurses without a cap, so
/// a document nested tens of thousands of link levels deep overflows
/// its stack; the Rust walk stops descending past depth 512 and simply
/// reports no context. Real documents nest a handful of levels.
pub fn find_link_context(stored_content: &str, target_id: &str) -> Option<String> {
  const MAX_DEPTH: usize = 512;
  let data = parse_stored_json(stored_content)?;
  let Some(blocks) = data.as_array() else {
    release_stored_json(data);
    return None;
  };
  let mut result: Option<String> = None;

  fn visit(
    items: &[Value],
    target_id: &str,
    result: &mut Option<String>,
    depth: usize,
  ) {
    if result.is_some() || depth > MAX_DEPTH {
      return;
    }
    let mut buffer = String::new();
    for raw in items {
      if result.is_some() {
        return;
      }
      let Some(node) = raw.as_object() else {
        continue;
      };
      if node.get("type").and_then(Value::as_str) == Some("link") {
        if let Some(href) = node.get("href").and_then(Value::as_str) {
          if parse_internal_link_href(href).as_deref() == Some(target_id) {
            let mut linked_text = String::new();
            if let Some(content) = node.get("content").and_then(Value::as_array) {
              for inner in content {
                if let Some(text) = inner
                  .as_object()
                  .and_then(|o| o.get("text"))
                  .and_then(Value::as_str)
                {
                  linked_text.push_str(text);
                }
              }
            }
            *result = Some(js_trim(&format!("{buffer}{linked_text}")).to_string());
            return;
          }
        }
      }
      if let Some(text) = node.get("text").and_then(Value::as_str) {
        buffer = format!("{buffer}{text} ");
        buffer = last_utf16_units(&buffer, 120);
      }
      if let Some(content) = node.get("content").and_then(Value::as_array) {
        visit(content, target_id, result, depth + 1);
        if result.is_some() {
          return;
        }
      }
    }
  }

  fn walk_blocks(
    blocks: &[Value],
    target_id: &str,
    result: &mut Option<String>,
    depth: usize,
  ) {
    if result.is_some() || depth > MAX_DEPTH {
      return;
    }
    for raw in blocks {
      if result.is_some() {
        return;
      }
      let Some(block) = raw.as_object() else {
        continue;
      };
      if let Some(content) = block.get("content").and_then(Value::as_array) {
        visit(content, target_id, result, depth);
        if result.is_some() {
          return;
        }
      }
      if let Some(children) = block.get("children").and_then(Value::as_array) {
        walk_blocks(children, target_id, result, depth + 1);
        if result.is_some() {
          return;
        }
      }
    }
  }

  walk_blocks(blocks, target_id, &mut result, 0);
  release_stored_json(data);
  result.filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn page_type_union_is_exactly_buns_seven() {
    let strs: Vec<&str> = PageType::ALL.iter().map(|t| t.as_str()).collect();
    assert_eq!(
      strs,
      ["rich", "html", "diagram", "markdown", "code", "file", "render"]
    );
    assert!(is_page_type("rich"));
    assert!(!is_page_type("mindmap"), "retired type must be rejected");
    assert!(!is_page_type(""));
    assert_eq!(PageType::default(), PageType::Rich);
    assert!(matches!(
      PageType::parse("mindmap"),
      Err(PageError::UnknownPageType(ref v)) if v == "mindmap"
    ));
  }

  #[test]
  fn note_identity_allowlists_match_bun_tuples() {
    let icons: Vec<&str> = NoteIcon::ALL.iter().map(|i| i.as_str()).collect();
    assert_eq!(
      icons,
      [
        "note", "book", "star", "heart", "idea", "question", "warning", "check", "code",
        "file", "folder", "calendar", "link", "photo", "music", "rocket"
      ]
    );
    let colors: Vec<&str> = NoteColor::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(
      colors,
      [
        "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime",
        "yellow", "orange"
      ]
    );
    assert!(is_note_icon("rocket") && !is_note_icon("Rocket"));
    assert!(is_note_color("teal") && !is_note_color("#fff"));
    assert!(matches!(
      NoteColor::parse("magenta"),
      Err(PageError::UnknownNoteIdentity(ref v)) if v == "magenta"
    ));
  }

  #[test]
  fn recovery_value_sets_are_the_closed_bun_sets() {
    assert_eq!(OperationKind::ALL.len(), 8);
    assert_eq!(
      OperationKind::PagePermanentDelete.as_str(),
      "page.permanent_delete"
    );
    assert_eq!(OperationStatus::Committed.as_str(), "committed");
    assert_eq!(RecoveryActor::LocalClient.as_str(), "local-client");
    assert_eq!(
      RevisionCaptureKind::BeforeSoftDelete.as_str(),
      "before_soft_delete"
    );
    assert!(OperationKind::from_str_exact("page.update").is_some());
    assert!(OperationKind::from_str_exact("page.delete").is_none());
    assert!(RecoveryActor::from_str_exact("root").is_none());
  }

  #[test]
  fn title_length_counts_code_points_like_zod_v4() {
    // Zod v4 string length counts Unicode code points (probed against
    // the installed Bun build): 200 astral characters pass the 200 cap
    // even though they are 400 UTF-16 units; 201 do not.
    let at_cap = "\u{1F600}".repeat(200);
    assert_eq!(utf16_len(&at_cap), 400);
    assert!(validate_title(&at_cap).is_ok());
    let over_cap = "\u{1F600}".repeat(201);
    assert!(matches!(
      validate_title(&over_cap),
      Err(PageError::Validation(_))
    ));
    // BMP boundary unchanged: code points and UTF-16 units coincide.
    assert!(validate_title("").is_err());
    assert!(validate_title(&"x".repeat(200)).is_ok());
    assert!(validate_title(&"x".repeat(201)).is_err());
  }

  #[test]
  fn schema_uuid_matches_probed_zod_rule() {
    // Accepted: v1–v8 with variant 8/9/a/b, nil, uppercase hex.
    assert!(is_schema_uuid("11111111-1111-1111-8111-111111111111"));
    assert!(is_schema_uuid("11111111-1111-8111-b111-111111111111"));
    assert!(is_schema_uuid("00000000-0000-0000-0000-000000000000"));
    // Max UUID: Zod 4.6.7 accepts the lowercase literal only (probed);
    // the uppercase form does not match the pattern's literal alternative.
    assert!(is_schema_uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"));
    assert!(!is_schema_uuid("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF"));
    assert!(!is_schema_uuid("ffffffff-ffff-ffff-ffff-fffffffffffF"));
    assert!(is_schema_uuid("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA"));
    // Rejected: version 0/9/a/f, variant 0/7/c/f, malformed shapes.
    assert!(!is_schema_uuid("11111111-1111-0111-8111-111111111111"));
    assert!(!is_schema_uuid("11111111-1111-9111-8111-111111111111"));
    assert!(!is_schema_uuid("11111111-1111-a111-8111-111111111111"));
    assert!(!is_schema_uuid("11111111-1111-4111-0111-111111111111"));
    assert!(!is_schema_uuid("11111111-1111-4111-c111-111111111111"));
    assert!(!is_schema_uuid("not-a-uuid"));
    assert!(!is_schema_uuid("11111111-1111-4111-8111-11111111111"));
    // The loose page-links predicate accepts any version/variant nibble.
    assert!(is_uuid("11111111-1111-9111-c111-111111111111"));
    assert!(!is_uuid("11111111-1111-4111-8111-11111111111g"));
  }

  #[test]
  fn dto_validation_rules() {
    let mut create = CreatePageInput {
      title: "T".to_string(),
      page_type: PageType::Rich,
      content: String::new(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    };
    assert!(create.validate().is_ok());
    create.title = String::new();
    assert!(create.validate().is_err());
    create.title = "T".to_string();
    create.parent_id = Some("nope".to_string());
    assert!(create.validate().is_err());
    create.parent_id = Some("11111111-1111-4111-8111-111111111111".to_string());
    assert!(create.validate().is_ok());

    let update = UpdatePageInput {
      title: None,
      content: None,
      version: 0,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    };
    assert!(matches!(
      update.validate(),
      Err(PageError::Validation(ref m)) if m.contains("version is required")
    ));
    assert!(update.is_noop());
    let update = UpdatePageInput {
      version: 1,
      icon: Some(None),
      ..update
    };
    assert!(update.validate().is_ok());
    assert!(!update.is_noop(), "clearing an icon is a real change");

    let mv = PageMoveInput {
      new_parent_id: None,
      new_position: -1,
    };
    assert!(mv.validate().is_err());
    let mv = PageMoveInput {
      new_parent_id: None,
      new_position: 0,
    };
    assert!(mv.validate().is_ok());

    let batch = BatchDeletePagesInput { ids: vec![] };
    assert!(batch.validate().is_err());
    let batch = BatchDeletePagesInput {
      ids: vec!["11111111-1111-4111-8111-111111111111".to_string()],
    };
    assert!(batch.validate().is_ok());
  }

  #[test]
  fn update_icon_color_deserialize_distinguishes_omitted_null_and_value() {
    // Omitted -> None (untouched). `version` is required, so every
    // payload carries it; the identity keys are what vary.
    let omitted: UpdatePageInput =
      serde_json::from_str(r#"{"version":1}"#).expect("omitted identity parses");
    assert_eq!(omitted.icon, None);
    assert_eq!(omitted.color, None);
    assert!(omitted.is_noop());

    // JSON null -> Some(None) (clear): a real change, not a no-op.
    let cleared: UpdatePageInput =
      serde_json::from_str(r#"{"version":1,"icon":null,"color":null}"#)
        .expect("null identity parses");
    assert_eq!(cleared.icon, Some(None));
    assert_eq!(cleared.color, Some(None));
    assert!(!cleared.is_noop(), "clearing identity is a real change");

    // Value -> Some(Some(v)) (set).
    let set: UpdatePageInput =
      serde_json::from_str(r#"{"version":1,"icon":"star","color":"teal"}"#)
        .expect("valued identity parses");
    assert_eq!(set.icon, Some(Some(NoteIcon::Star)));
    assert_eq!(set.color, Some(Some(NoteColor::Teal)));

    // The three states are pairwise distinct for each field.
    assert_ne!(omitted.icon, cleared.icon);
    assert_ne!(cleared.icon, set.icon);
    assert_ne!(omitted.icon, set.icon);
    assert_ne!(omitted.color, cleared.color);
    assert_ne!(cleared.color, set.color);
    assert_ne!(omitted.color, set.color);

    // Mixed payloads keep each field independent.
    let mixed: UpdatePageInput =
      serde_json::from_str(r#"{"version":1,"icon":null,"color":"red"}"#)
        .expect("mixed identity parses");
    assert_eq!(mixed.icon, Some(None));
    assert_eq!(mixed.color, Some(Some(NoteColor::Red)));
    let mixed2: UpdatePageInput =
      serde_json::from_str(r#"{"version":1,"icon":"rocket"}"#)
        .expect("icon-only identity parses");
    assert_eq!(mixed2.icon, Some(Some(NoteIcon::Rocket)));
    assert_eq!(mixed2.color, None);
  }

  #[test]
  fn internal_link_href_rules() {
    assert_eq!(
      parse_internal_link_href("#/page/11111111-1111-4111-8111-111111111111"),
      Some("11111111-1111-4111-8111-111111111111".to_string())
    );
    // Loose 8+ rule: short ids rejected, non-8-char ids accepted.
    assert_eq!(parse_internal_link_href("#/page/short"), None);
    assert_eq!(
      parse_internal_link_href("#/page/12345678"),
      Some("12345678".to_string())
    );
    assert_eq!(parse_internal_link_href("https://example.com"), None);
    assert_eq!(
      build_internal_link_href("abc12345"),
      "#/page/abc12345"
    );
  }

  #[test]
  fn extract_page_links_walks_content_and_children_only() {
    let doc = r##"[{"type":"paragraph","content":[{"type":"text","text":"see "},{"type":"link","href":"#/page/aaaaaaaa-1111-4111-8111-111111111111","content":[{"type":"text","text":"A"}]}]}]"##;
    assert_eq!(
      extract_page_links(doc),
      ["aaaaaaaa-1111-4111-8111-111111111111"]
    );
    // Malformed and non-array inputs are total: empty.
    assert!(extract_page_links("not json").is_empty());
    assert!(extract_page_links(r#"{"blocks":[]}"#).is_empty());
    // Plain text resembling a link is never indexed.
    let prose = r##"[{"type":"paragraph","content":[{"type":"text","text":"#/page/aaaaaaaa-1111-4111-8111-111111111111"}]}]"##;
    assert!(extract_page_links(prose).is_empty());
    // Duplicates collapse, first-seen order kept.
    let dup = r##"[{"type":"paragraph","content":[{"type":"link","href":"#/page/bbbbbbbb-1111-4111-8111-111111111111","content":[]},{"type":"link","href":"#/page/bbbbbbbb-1111-4111-8111-111111111111","content":[]}]}]"##;
    assert_eq!(
      extract_page_links(dup),
      ["bbbbbbbb-1111-4111-8111-111111111111"]
    );
  }

  #[test]
  fn iterative_json_parser_accepts_valid_and_rejects_malformed() {
    // Valid shapes, including escapes, numbers and nesting.
    let v = parse_stored_json(r#"{"a":[1,-2.5e3,true,false,null,"x\nAé"],"b":{}}"#)
      .expect("valid doc parses");
    assert_eq!(v["a"][5], Value::String("x\nAé".to_string()));
    assert_eq!(v["a"][1], serde_json::json!(-2.5e3));
    assert_eq!(parse_stored_json("  [1, 2]  "), Some(serde_json::json!([1, 2])));
    assert_eq!(parse_stored_json(r#""\ud83d\ude00""#), Some(Value::String("😀".to_string())));
    // Duplicate keys: last wins (JSON.parse semantics).
    assert_eq!(parse_stored_json(r#"{"k":1,"k":2}"#).expect("dup keys")["k"], serde_json::json!(2));
    // Malformed inputs are total: None.
    for bad in [
      "",
      " ",
      "[1,]",
      "{\"a\":1,}",
      "{\"a\"}",
      "{\"a\":}",
      "[1 2]",
      "tru",
      "01",
      "1.",
      ".5",
      "\"unterminated",
      "\"bad\\xescape\"",
      "[1,2",
      "{\"a\":1",
      "123abc",
      "[1]]",
      "{'single':1}",
    ] {
      assert!(parse_stored_json(bad).is_none(), "must reject: {bad:?}");
    }
    // Deep nesting parses without recursion (100k levels). The tree
    // must be released iteratively: a plain drop recurses and would
    // overflow — exactly what `release_stored_json` exists for.
    let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let parsed = parse_stored_json(&deep).expect("deep doc parses");
    release_stored_json(parsed);
  }

  #[test]
  fn find_link_context_returns_surrounding_text() {
    let target = "aaaaaaaa-1111-4111-8111-111111111111";
    let doc = format!(
      r##"[{{"type":"paragraph","content":[{{"type":"text","text":"Before "}},{{"type":"link","href":"#/page/{target}","content":[{{"type":"text","text":"the link"}}]}}]}}]"##
    );
    // Bun appends a space after each text node (`${buffer}${text} `),
    // so the snippet keeps the text's own trailing space plus the
    // appended one: "Before  the link" with two spaces. Preserved.
    assert_eq!(
      find_link_context(&doc, target),
      Some("Before  the link".to_string())
    );
    assert_eq!(find_link_context(&doc, "missing-target"), None);
    assert_eq!(find_link_context("not json", target), None);
  }
}
