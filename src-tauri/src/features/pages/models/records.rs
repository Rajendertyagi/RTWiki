use super::*;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageDocument {
  pub id: String,
  pub title: String,
  pub content: String,
  /// Precomputed plain-text preview sourced from `pages.preview_text`.
  pub preview: String,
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
  /// changes, never on content edits. Not part of the JSON DTO.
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
  /// Living pages linking to this page; populated only on summary/list DTOs.
  /// Absent on single-page DTOs; treat as 0.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub backlink_count: Option<i64>,
}

/// Internal Rust alias so existing full-document call sites stay readable
/// while `ts-rs` exports the canonical `PageDocument` wire contract.
pub type Page = PageDocument;

/// Lightweight page metadata returned by list, tree, and trash endpoints.
/// Strictly omits `content` and carries persisted `preview` (`pages.preview_text`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageSummary {
  pub id: String,
  pub title: String,
  /// Precomputed plain-text preview sourced from `pages.preview_text`.
  pub preview: String,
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
  /// Structural counter: internal only, omitted from JSON.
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
  /// Living pages linking to this page; populated on living list/tree DTOs.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub backlink_count: Option<i64>,
}

impl PageDocument {
  /// Losslessly projects a full `PageDocument` to a `PageSummary`.
  pub fn to_summary(&self) -> PageSummary {
    PageSummary {
      id: self.id.clone(),
      title: self.title.clone(),
      preview: self.preview.clone(),
      page_type: self.page_type,
      parent_id: self.parent_id.clone(),
      position: self.position,
      created_at: self.created_at.clone(),
      updated_at: self.updated_at.clone(),
      deleted_at: self.deleted_at.clone(),
      version: self.version,
      structure_version: self.structure_version,
      icon: self.icon,
      color: self.color,
      is_template: self.is_template,
      is_snippet: self.is_snippet,
      backlink_count: self.backlink_count,
    }
  }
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SiblingRef {
  pub id: String,
  pub position: i64,
}

/// Result of a hierarchy move (`MovePageResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageListResult {
  pub pages: Vec<PageSummary>,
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
