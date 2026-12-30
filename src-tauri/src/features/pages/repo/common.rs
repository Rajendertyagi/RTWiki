use super::*;

/// Full page document columns (includes `content` and `preview_text`), plus `structure_version` last.
macro_rules! page_columns {
  () => {
    "id, title, content, preview_text, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version"
  };
}

/// Summary-only page columns — strictly omits `content` so list/tree/trash SQL never loads bodies.
macro_rules! page_summary_columns {
  () => {
    "id, title, preview_text, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version"
  };
}

/// Table-aliased (`p.`) summary-only page columns — strictly omits `p.content`.
macro_rules! page_summary_columns_aliased {
  () => {
    "p.id, p.title, p.preview_text, p.page_type, p.parent_id, p.position, p.created_at, p.updated_at, p.deleted_at, p.version, p.icon, p.color, p.is_template, p.is_snippet, p.structure_version"
  };
}

/// `page_revisions` columns in table order (migrations 015+016+017).
macro_rules! revision_columns {
  () => {
    "id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet"
  };
}

/// `operation_log` columns in table order (migration 015).
macro_rules! operation_columns {
  () => {
    "id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at"
  };
}

pub(super) use {
  operation_columns, page_columns, page_summary_columns, page_summary_columns_aliased,
  revision_columns,
};

pub(super) const PAGE_SUMMARY_COLUMNS: &str = page_summary_columns!();
pub(super) const PAGE_SUMMARY_COLUMNS_ALIASED: &str = page_summary_columns_aliased!();

/// Current UTC time as Bun's `new Date().toISOString()`:
/// `YYYY-MM-DDTHH:mm:ss.sssZ` with exactly three fractional digits.
/// `pub(crate)` for the Round B service layer (visibility only; the
/// Round A logic is unchanged).
pub(crate) fn now_iso() -> String {
  chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string()
}

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`PageError::Database`].
/// `pub(crate)` for the Round B service layer (visibility only).
pub(crate) async fn run<T, F>(worker: &DbWorker, f: F) -> PageResult<T>
where
  F: FnOnce(&mut Connection) -> PageResult<T> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<PageResult<T>, CoreError>(f(conn)))
    .await
    .map_err(PageError::Database)?;
  inner
}

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, rollback on any
/// error, early return or unwind. The one implementation lives in
/// [`crate::core::db::with_immediate_tx`] (`BEGIN IMMEDIATE` … `COMMIT`
/// bookkeeping with `catch_unwind` for panic rollback — not an RAII
/// `rusqlite::Transaction`); this re-export keeps the pages-slice call
/// sites unchanged.
/// `pub(crate)` for the Round B service layer (visibility only).
pub(crate) use crate::core::db::with_immediate_tx;

/// Bun `rowToPage`, including its falsy-string rules: empty-string
/// `parent_id`/`deleted_at` read as `null` (`|| null`), while icon/
/// colour use `?? null` (only SQL NULL is unset). Unknown stored
/// icon/colour strings (unreachable through the guarded writers) read
/// as unset; an unknown stored `page_type` is refused loudly instead
/// of Bun's blind cast — see the Round A report.
pub(super) fn row_to_page(row: &rusqlite::Row) -> PageResult<Page> {
  let page_type_raw: String = row.get(4)?;
  let page_type = PageType::parse(&page_type_raw)?;
  let parent_id: Option<String> = row.get(5)?;
  let deleted_at: Option<String> = row.get(9)?;
  let icon_raw: Option<String> = row.get(11)?;
  let color_raw: Option<String> = row.get(12)?;
  let is_template: Option<i64> = row.get(13)?;
  let is_snippet: Option<i64> = row.get(14)?;
  let structure_version: Option<i64> = row.get(15)?;
  let position = ensure_safe_js_int(row.get::<_, Option<i64>>(6)?.unwrap_or(0), 0, "position")?;
  let version = ensure_safe_js_int(row.get::<_, Option<i64>>(10)?.unwrap_or(0), 1, "version")?;
  Ok(Page {
    id: row.get(0)?,
    title: row.get(1)?,
    content: row.get(2)?,
    preview: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
    page_type,
    parent_id: parent_id.filter(|s| !s.is_empty()),
    position,
    created_at: row.get(7)?,
    updated_at: row.get(8)?,
    deleted_at: deleted_at.filter(|s| !s.is_empty()),
    version,
    structure_version: structure_version.unwrap_or(0),
    icon: icon_raw.and_then(|s| NoteIcon::from_str_exact(&s)),
    color: color_raw.and_then(|s| NoteColor::from_str_exact(&s)),
    is_template: is_template.unwrap_or(0) != 0,
    is_snippet: is_snippet.unwrap_or(0) != 0,
    backlink_count: None,
  })
}

/// Maps a summary-only SQL row (`page_summary_columns!()` — no `content`) into [`PageSummary`].
pub(super) fn row_to_page_summary(
  row: &rusqlite::Row,
  backlink_count: Option<i64>,
) -> PageResult<PageSummary> {
  let page_type_raw: String = row.get(3)?;
  let page_type = PageType::parse(&page_type_raw)?;
  let parent_id: Option<String> = row.get(4)?;
  let deleted_at: Option<String> = row.get(8)?;
  let icon_raw: Option<String> = row.get(10)?;
  let color_raw: Option<String> = row.get(11)?;
  let is_template: Option<i64> = row.get(12)?;
  let is_snippet: Option<i64> = row.get(13)?;
  let structure_version: Option<i64> = row.get(14)?;
  let position = ensure_safe_js_int(row.get::<_, Option<i64>>(5)?.unwrap_or(0), 0, "position")?;
  let version = ensure_safe_js_int(row.get::<_, Option<i64>>(9)?.unwrap_or(0), 1, "version")?;
  let backlink_count = match backlink_count {
    Some(c) => Some(ensure_safe_js_int(c, 0, "backlinkCount")?),
    None => None,
  };
  Ok(PageSummary {
    id: row.get(0)?,
    title: row.get(1)?,
    preview: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
    page_type,
    parent_id: parent_id.filter(|s| !s.is_empty()),
    position,
    created_at: row.get(6)?,
    updated_at: row.get(7)?,
    deleted_at: deleted_at.filter(|s| !s.is_empty()),
    version,
    structure_version: structure_version.unwrap_or(0),
    icon: icon_raw.and_then(|s| NoteIcon::from_str_exact(&s)),
    color: color_raw.and_then(|s| NoteColor::from_str_exact(&s)),
    is_template: is_template.unwrap_or(0) != 0,
    is_snippet: is_snippet.unwrap_or(0) != 0,
    backlink_count,
  })
}

/// Bun `revisionRowToSnapshot` (same `|| null` / `?? null` / `!== 0`
/// rules as [`row_to_page`]).
pub(super) fn revision_row_to_snapshot(row: &rusqlite::Row) -> PageResult<RevisionSnapshot> {
  let page_type_raw: String = row.get(5)?;
  let capture_kind_raw: String = row.get(11)?;
  let actor_raw: Option<String> = row.get(12)?;
  let icon_raw: Option<String> = row.get(15)?;
  let color_raw: Option<String> = row.get(16)?;
  let is_template: Option<i64> = row.get(17)?;
  let is_snippet: Option<i64> = row.get(18)?;
  let parent_id: Option<String> = row.get(6)?;
  let version = ensure_safe_js_int(row.get::<_, Option<i64>>(2)?.unwrap_or(0), 1, "version")?;
  let position = ensure_safe_js_int(row.get::<_, Option<i64>>(7)?.unwrap_or(0), 0, "position")?;
  Ok(RevisionSnapshot {
    id: row.get(0)?,
    page_id: row.get(1)?,
    version,
    title: row.get(3)?,
    content: row.get(4)?,
    page_type: PageType::parse(&page_type_raw)?,
    parent_id: parent_id.filter(|s| !s.is_empty()),
    position,
    search_content: row.get(8)?,
    children_snapshot: row.get(9)?,
    links_snapshot: row.get(10)?,
    capture_kind: RevisionCaptureKind::from_str_exact(&capture_kind_raw).ok_or_else(|| {
      PageError::Validation(format!("unknown revision capture kind: {capture_kind_raw}"))
    })?,
    actor: actor_raw.and_then(|s| RecoveryActor::from_str_exact(&s)),
    captured_at: row.get(13)?,
    created_at: row.get(14)?,
    icon: icon_raw.and_then(|s| NoteIcon::from_str_exact(&s)),
    color: color_raw.and_then(|s| NoteColor::from_str_exact(&s)),
    is_template: is_template.unwrap_or(0) != 0,
    is_snippet: is_snippet.unwrap_or(0) != 0,
  })
}

/// Bun's inline `listOperations` row mapping (same `|| null` rules).
pub(super) fn operation_row_to_record(row: &rusqlite::Row) -> PageResult<OperationRecord> {
  let kind_raw: String = row.get(1)?;
  let status_raw: String = row.get(7)?;
  let actor_raw: Option<String> = row.get(6)?;
  let non_empty = |v: Option<String>| v.filter(|s| !s.is_empty());
  Ok(OperationRecord {
    id: row.get(0)?,
    operation_kind: OperationKind::from_str_exact(&kind_raw)
      .ok_or_else(|| PageError::Validation(format!("unknown operation kind: {kind_raw}")))?,
    target_page_id: non_empty(row.get(2)?),
    target_attachment_id: non_empty(row.get(3)?),
    before_revision_id: non_empty(row.get(4)?),
    after_revision_id: non_empty(row.get(5)?),
    actor: actor_raw.and_then(|s| RecoveryActor::from_str_exact(&s)),
    status: OperationStatus::from_str_exact(&status_raw)
      .ok_or_else(|| PageError::Validation(format!("unknown operation status: {status_raw}")))?,
    created_at: row.get(8)?,
  })
}

// ---------------------------------------------------------------------------
// Recovery data primitives (Bun `*Core` functions: caller owns the tx)
// ---------------------------------------------------------------------------
