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
  js_trim, BacklinkRef, ChildSnapshot, ListPagesOptions, MovePageResult, NoteColor, NoteIcon,
  OperationKind, OperationRecord, OperationStatus, Page, PageError, PageListResult, PageResult,
  PageType, PruneResult, RecoveryActor, RevisionCaptureKind, RevisionSnapshot, SiblingRef,
  RECOVERY_RETENTION_DAYS,
};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Page columns in Bun's SELECT order, plus `structure_version` last.
const PAGE_COLUMNS: &str = "id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version";

/// `page_revisions` columns in table order (migrations 015+016+017).
const REVISION_COLUMNS: &str = "id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet";

/// `operation_log` columns in table order (migration 015).
const OPERATION_COLUMNS: &str = "id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at";

/// Current UTC time as Bun's `new Date().toISOString()`:
/// `YYYY-MM-DDTHH:mm:ss.sssZ` with exactly three fractional digits.
/// `pub(crate)` for the Round B service layer (visibility only; the
/// Round A logic is unchanged).
pub(crate) fn now_iso() -> String {
  chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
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

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, `ROLLBACK` on any
/// error — Bun's transactional-wrapper shape verbatim. If `COMMIT`
/// itself fails (e.g. a deferred constraint checked at commit time),
/// the transaction is still active on SQLite, so a best-effort
/// `ROLLBACK` follows: the worker connection must never be left inside
/// a transaction for the next job. A rollback failure is ignored —
/// the commit error is the one that matters.
/// `pub(crate)` for the Round B service layer (visibility only).
pub(crate) fn with_immediate_tx<T>(
  conn: &mut Connection,
  f: impl FnOnce(&mut Connection) -> PageResult<T>,
) -> PageResult<T> {
  conn.execute_batch("BEGIN IMMEDIATE")?;
  match f(conn) {
    Ok(value) => match conn.execute_batch("COMMIT") {
      Ok(()) => Ok(value),
      Err(commit_err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(commit_err.into())
      }
    },
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      Err(err)
    }
  }
}

/// Bun `rowToPage`, including its falsy-string rules: empty-string
/// `parent_id`/`deleted_at` read as `null` (`|| null`), while icon/
/// colour use `?? null` (only SQL NULL is unset). Unknown stored
/// icon/colour strings (unreachable through the guarded writers) read
/// as unset; an unknown stored `page_type` is refused loudly instead
/// of Bun's blind cast — see the Round A report.
fn row_to_page(row: &rusqlite::Row) -> PageResult<Page> {
  let page_type_raw: String = row.get(3)?;
  let page_type = PageType::parse(&page_type_raw)?;
  let parent_id: Option<String> = row.get(4)?;
  let deleted_at: Option<String> = row.get(8)?;
  let icon_raw: Option<String> = row.get(10)?;
  let color_raw: Option<String> = row.get(11)?;
  let is_template: Option<i64> = row.get(12)?;
  let is_snippet: Option<i64> = row.get(13)?;
  let structure_version: Option<i64> = row.get(14)?;
  Ok(Page {
    id: row.get(0)?,
    title: row.get(1)?,
    content: row.get(2)?,
    page_type,
    parent_id: parent_id.filter(|s| !s.is_empty()),
    position: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
    created_at: row.get(6)?,
    updated_at: row.get(7)?,
    deleted_at: deleted_at.filter(|s| !s.is_empty()),
    version: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
    structure_version: structure_version.unwrap_or(0),
    icon: icon_raw.and_then(|s| NoteIcon::from_str_exact(&s)),
    color: color_raw.and_then(|s| NoteColor::from_str_exact(&s)),
    is_template: is_template.unwrap_or(0) != 0,
    is_snippet: is_snippet.unwrap_or(0) != 0,
    backlink_count: None,
  })
}

/// Bun `revisionRowToSnapshot` (same `|| null` / `?? null` / `!== 0`
/// rules as [`row_to_page`]).
fn revision_row_to_snapshot(row: &rusqlite::Row) -> PageResult<RevisionSnapshot> {
  let page_type_raw: String = row.get(5)?;
  let capture_kind_raw: String = row.get(11)?;
  let actor_raw: Option<String> = row.get(12)?;
  let icon_raw: Option<String> = row.get(15)?;
  let color_raw: Option<String> = row.get(16)?;
  let is_template: Option<i64> = row.get(17)?;
  let is_snippet: Option<i64> = row.get(18)?;
  let parent_id: Option<String> = row.get(6)?;
  Ok(RevisionSnapshot {
    id: row.get(0)?,
    page_id: row.get(1)?,
    version: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
    title: row.get(3)?,
    content: row.get(4)?,
    page_type: PageType::parse(&page_type_raw)?,
    parent_id: parent_id.filter(|s| !s.is_empty()),
    position: row.get::<_, Option<i64>>(7)?.unwrap_or(0),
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
fn operation_row_to_record(row: &rusqlite::Row) -> PageResult<OperationRecord> {
  let kind_raw: String = row.get(1)?;
  let status_raw: String = row.get(7)?;
  let actor_raw: Option<String> = row.get(6)?;
  let non_empty = |v: Option<String>| v.filter(|s| !s.is_empty());
  Ok(OperationRecord {
    id: row.get(0)?,
    operation_kind: OperationKind::from_str_exact(&kind_raw).ok_or_else(|| {
      PageError::Validation(format!("unknown operation kind: {kind_raw}"))
    })?,
    target_page_id: non_empty(row.get(2)?),
    target_attachment_id: non_empty(row.get(3)?),
    before_revision_id: non_empty(row.get(4)?),
    after_revision_id: non_empty(row.get(5)?),
    actor: actor_raw.and_then(|s| RecoveryActor::from_str_exact(&s)),
    status: OperationStatus::from_str_exact(&status_raw).ok_or_else(|| {
      PageError::Validation(format!("unknown operation status: {status_raw}"))
    })?,
    created_at: row.get(8)?,
  })
}

// ---------------------------------------------------------------------------
// Recovery data primitives (Bun `*Core` functions: caller owns the tx)
// ---------------------------------------------------------------------------

/// Inserts one revision snapshot. Caller must hold the write lock.
pub fn insert_revision_core(conn: &mut Connection, revision: &RevisionSnapshot) -> PageResult<()> {
  conn.execute(
    "INSERT INTO page_revisions
       (id, page_id, version, title, content, page_type, parent_id, position,
        search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at,
        icon, color, is_template, is_snippet)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    params![
      revision.id,
      revision.page_id,
      revision.version,
      revision.title,
      revision.content,
      revision.page_type.as_str(),
      revision.parent_id,
      revision.position,
      revision.search_content,
      revision.children_snapshot,
      revision.links_snapshot,
      revision.capture_kind.as_str(),
      revision.actor.map(|a| a.as_str()),
      revision.captured_at,
      revision.created_at,
      revision.icon.map(|i| i.as_str()),
      revision.color.map(|c| c.as_str()),
      if revision.is_template { 1 } else { 0 },
      if revision.is_snippet { 1 } else { 0 },
    ],
  )?;
  Ok(())
}

/// Inserts one committed operation record. Caller must hold the write lock.
pub fn insert_operation_core(conn: &mut Connection, operation: &OperationRecord) -> PageResult<()> {
  conn.execute(
    "INSERT INTO operation_log
       (id, operation_kind, target_page_id, target_attachment_id, before_revision_id,
        after_revision_id, actor, status, created_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    params![
      operation.id,
      operation.operation_kind.as_str(),
      operation.target_page_id,
      operation.target_attachment_id,
      operation.before_revision_id,
      operation.after_revision_id,
      operation.actor.map(|a| a.as_str()),
      operation.status.as_str(),
      operation.created_at,
    ],
  )?;
  Ok(())
}

/// One revision by id + owning page, or `None`.
pub fn get_revision_core(
  conn: &mut Connection,
  id: &str,
  page_id: &str,
) -> PageResult<Option<RevisionSnapshot>> {
  let sql = format!("SELECT {REVISION_COLUMNS} FROM page_revisions WHERE id = ? AND page_id = ?");
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![id, page_id])?;
  let row = match rows.next()? {
    Some(row) => Some(revision_row_to_snapshot(row)?),
    None => None,
  };
  Ok(row)
}

/// Newest-first, bounded history for one page.
pub fn get_revision<'a>(
  worker: &'a DbWorker,
  id: &str,
  page_id: &str,
) -> impl std::future::Future<Output = PageResult<Option<RevisionSnapshot>>> + Send + 'a {
  let id = id.to_string();
  let page_id = page_id.to_string();
  async move { run(worker, move |conn| get_revision_core(conn, &id, &page_id)).await }
}

/// Newest-first, bounded history for one page.
pub fn list_revisions_core(
  conn: &mut Connection,
  page_id: &str,
  limit: i64,
) -> PageResult<Vec<RevisionSnapshot>> {
  let sql = format!(
    "SELECT {REVISION_COLUMNS} FROM page_revisions WHERE page_id = ? ORDER BY captured_at DESC, rowid DESC LIMIT ?"
  );
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![page_id, limit])?;
  let mut out = Vec::new();
  while let Some(row) = rows.next()? {
    out.push(revision_row_to_snapshot(row)?);
  }
  Ok(out)
}

/// Newest-first, bounded history for one page.
pub fn list_revisions<'a>(
  worker: &'a DbWorker,
  page_id: &str,
  limit: i64,
) -> impl std::future::Future<Output = PageResult<Vec<RevisionSnapshot>>> + Send + 'a {
  let page_id = page_id.to_string();
  async move { run(worker, move |conn| list_revisions_core(conn, &page_id, limit)).await }
}

/// Newest eligible pre-delete snapshot for a page, or `None` when the
/// page was trashed before migration 015 or every snapshot expired.
/// The cutoff (`now - RECOVERY_RETENTION_DAYS`) is computed here,
/// exactly as Bun computes it inside the function.
pub fn find_latest_pre_delete_revision_core(
  conn: &mut Connection,
  page_id: &str,
) -> PageResult<Option<RevisionSnapshot>> {
  let cutoff = (chrono::Utc::now() - chrono::Duration::days(RECOVERY_RETENTION_DAYS))
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  let sql = format!(
    "SELECT {REVISION_COLUMNS} FROM page_revisions
     WHERE page_id = ?
       AND capture_kind = 'before_soft_delete'
       AND captured_at >= ?
       AND search_content IS NOT NULL
       AND children_snapshot IS NOT NULL
       AND links_snapshot IS NOT NULL
     ORDER BY captured_at DESC, rowid DESC
     LIMIT 1"
  );
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![page_id, cutoff])?;
  let row = match rows.next()? {
    Some(row) => Some(revision_row_to_snapshot(row)?),
    None => None,
  };
  Ok(row)
}

/// Newest eligible pre-delete snapshot for a page (see core).
pub fn find_latest_pre_delete_revision<'a>(
  worker: &'a DbWorker,
  page_id: &str,
) -> impl std::future::Future<Output = PageResult<Option<RevisionSnapshot>>> + Send + 'a {
  let page_id = page_id.to_string();
  async move {
    run(worker, move |conn| {
      find_latest_pre_delete_revision_core(conn, &page_id)
    })
    .await
  }
}

/// Newest-first, bounded recent operations.
pub fn list_operations_core(conn: &mut Connection, limit: i64) -> PageResult<Vec<OperationRecord>> {
  let sql = format!(
    "SELECT {OPERATION_COLUMNS} FROM operation_log ORDER BY created_at DESC, rowid DESC LIMIT ?"
  );
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![limit])?;
  let mut out = Vec::new();
  while let Some(row) = rows.next()? {
    out.push(operation_row_to_record(row)?);
  }
  Ok(out)
}

/// Newest-first, bounded recent operations.
pub fn list_operations<'a>(
  worker: &'a DbWorker,
  limit: i64,
) -> impl std::future::Future<Output = PageResult<Vec<OperationRecord>>> + Send + 'a {
  async move { run(worker, move |conn| list_operations_core(conn, limit)).await }
}

/// Outgoing link targets, in deterministic order for snapshot comparison.
pub fn list_outgoing_link_targets_core(
  conn: &mut Connection,
  source_id: &str,
) -> PageResult<Vec<String>> {
  let mut stmt =
    conn.prepare("SELECT target_id FROM page_links WHERE source_id = ? ORDER BY target_id")?;
  let mapped = stmt.query_map(params![source_id], |row| row.get::<_, String>(0))?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Outgoing link targets, in deterministic order.
pub fn list_outgoing_link_targets<'a>(
  worker: &'a DbWorker,
  source_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<String>>> + Send + 'a {
  let source_id = source_id.to_string();
  async move {
    run(worker, move |conn| {
      list_outgoing_link_targets_core(conn, &source_id)
    })
    .await
  }
}

/// Stored `structure_version` for a page (any state), or 0 when missing.
pub fn get_structure_version_core(conn: &mut Connection, id: &str) -> PageResult<i64> {
  let mut stmt = conn.prepare("SELECT structure_version FROM pages WHERE id = ?")?;
  let value = stmt
    .query_row(params![id], |row| row.get::<_, Option<i64>>(0))
    .optional()?;
  Ok(value.flatten().unwrap_or(0))
}

/// Stored `structure_version` for a page, or 0 when missing.
pub fn get_structure_version<'a>(
  worker: &'a DbWorker,
  id: &str,
) -> impl std::future::Future<Output = PageResult<i64>> + Send + 'a {
  let id = id.to_string();
  async move { run(worker, move |conn| get_structure_version_core(conn, &id)).await }
}

/// One transactional retention pass (core; caller owns the tx).
/// Expired operations go first; a revision is then eligible only when
/// it is not the newest for its page, is past the age or per-page cap
/// policy, and is referenced by no remaining operation. If the final
/// dangling-reference assertion fails, the caller rolls back.
pub fn prune_recovery_data_core(
  conn: &mut Connection,
  cutoff_iso: &str,
  max_per_page: i64,
) -> PageResult<PruneResult> {
  let operations_deleted = conn.execute(
    "DELETE FROM operation_log WHERE created_at < ?",
    params![cutoff_iso],
  )? as i64;
  let revisions_deleted = conn.execute(
    "DELETE FROM page_revisions
     WHERE id IN (
       SELECT ranked.id FROM (
         SELECT id, captured_at,
                ROW_NUMBER() OVER (PARTITION BY page_id ORDER BY captured_at DESC, rowid DESC) AS rn
         FROM page_revisions
       ) ranked
       WHERE ranked.rn > 1 AND (ranked.rn > ? OR ranked.captured_at < ?)
     )
     AND id NOT IN (SELECT before_revision_id FROM operation_log WHERE before_revision_id IS NOT NULL)
     AND id NOT IN (SELECT after_revision_id FROM operation_log WHERE after_revision_id IS NOT NULL)",
    params![max_per_page, cutoff_iso],
  )? as i64;

  let dangling: i64 = conn.query_row(
    "SELECT COUNT(*) AS n FROM operation_log ol
     WHERE (ol.before_revision_id IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM page_revisions pr WHERE pr.id = ol.before_revision_id))
        OR (ol.after_revision_id IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM page_revisions pr WHERE pr.id = ol.after_revision_id))",
    [],
    |row| row.get(0),
  )?;
  if dangling > 0 {
    return Err(PageError::PruneDanglingReferences);
  }
  Ok(PruneResult {
    operations_deleted,
    revisions_deleted,
  })
}

/// Transactional retention pass (Bun `pruneRecoveryData` wrapper).
pub fn prune_recovery_data<'a>(
  worker: &'a DbWorker,
  cutoff_iso: &str,
  max_per_page: i64,
) -> impl std::future::Future<Output = PageResult<PruneResult>> + Send + 'a {
  let cutoff_iso = cutoff_iso.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| {
        prune_recovery_data_core(c, &cutoff_iso, max_per_page)
      })
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Page CRUD
// ---------------------------------------------------------------------------

/// Arguments for [`create_page_core`] (Bun `createPage` parameters).
#[derive(Debug, Clone)]
pub struct CreatePageCoreArgs {
  pub id: String,
  pub title: String,
  pub page_type: PageType,
  pub content: String,
  /// Searchable text for the new `search_index` row. Computed by the
  /// service layer (Round B); the repository stores it verbatim.
  pub search_content: String,
  pub parent_id: Option<String>,
  pub position: i64,
  pub icon: Option<NoteIcon>,
  pub color: Option<NoteColor>,
  pub is_template: bool,
  pub is_snippet: bool,
}

/// Inserts a page row (version 1) and its search row, then returns the
/// stored page. No transaction — Bun's `createPage` runs two bare
/// statements and the service owns the surrounding `BEGIN IMMEDIATE`.
/// Identity values are typed enums here, which subsumes Bun's runtime
/// `UnknownNoteIdentityError` guard for typed callers; untyped
/// boundaries use [`NoteIcon::parse`]/[`NoteColor::parse`].
pub fn create_page_core(conn: &mut Connection, args: &CreatePageCoreArgs) -> PageResult<Page> {
  let now = now_iso();
  conn.execute(
    "INSERT INTO pages
       (id, title, content, page_type, parent_id, position, created_at, updated_at, version, icon, color, is_template, is_snippet)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?)",
    params![
      args.id,
      args.title,
      args.content,
      args.page_type.as_str(),
      args.parent_id,
      args.position,
      now,
      now,
      args.icon.map(|i| i.as_str()),
      args.color.map(|c| c.as_str()),
      if args.is_template { 1 } else { 0 },
      if args.is_snippet { 1 } else { 0 },
    ],
  )?;
  conn.execute(
    "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)",
    params![args.id, args.title, args.search_content],
  )?;
  get_page_or_throw_core(conn, &args.id)
}

/// Inserts a page and its search row (see [`create_page_core`]).
pub fn create_page<'a>(
  worker: &'a DbWorker,
  args: CreatePageCoreArgs,
) -> impl std::future::Future<Output = PageResult<Page>> + Send + 'a {
  async move { run(worker, move |conn| create_page_core(conn, &args)).await }
}

/// Next free position at the end of the given parent's living children.
pub fn next_child_position_core(conn: &mut Connection, parent_id: Option<&str>) -> PageResult<i64> {
  let pos: Option<i64> = conn.query_row(
    "SELECT COALESCE(MAX(position) + 1, 0) AS pos FROM pages WHERE parent_id IS ? AND deleted_at IS NULL",
    params![parent_id],
    |row| row.get(0),
  )?;
  Ok(pos.unwrap_or(0))
}

/// Next free position at the end of the given parent's living children.
pub fn next_child_position<'a>(
  worker: &'a DbWorker,
  parent_id: Option<&str>,
) -> impl std::future::Future<Output = PageResult<i64>> + Send + 'a {
  let parent_id = parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      next_child_position_core(conn, parent_id.as_deref())
    })
    .await
  }
}

/// Living page by id, or `None` (trashed pages are invisible here).
pub fn get_page_core(conn: &mut Connection, id: &str) -> PageResult<Option<Page>> {
  let sql = format!("SELECT {PAGE_COLUMNS} FROM pages WHERE id = ? AND deleted_at IS NULL");
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![id])?;
  let row = match rows.next()? {
    Some(row) => Some(row_to_page(row)?),
    None => None,
  };
  Ok(row)
}

/// Living page by id, or `None`.
pub fn get_page<'a>(
  worker: &'a DbWorker,
  id: &str,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move { run(worker, move |conn| get_page_core(conn, &id)).await }
}

/// Page by id in any state (including trashed); restore cores read
/// through this. Not a Bun export — Bun's restore cores query inline.
/// `pub(crate)` for the Round B service layer (visibility only).
pub(crate) fn get_page_including_trashed(conn: &mut Connection, id: &str) -> PageResult<Option<Page>> {
  let sql = format!("SELECT {PAGE_COLUMNS} FROM pages WHERE id = ?");
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![id])?;
  let row = match rows.next()? {
    Some(row) => Some(row_to_page(row)?),
    None => None,
  };
  Ok(row)
}

/// Living page by id, or [`PageError::NotFound`] (Bun `getPageOrThrow`).
pub fn get_page_or_throw_core(conn: &mut Connection, id: &str) -> PageResult<Page> {
  get_page_core(conn, id)?.ok_or_else(|| PageError::NotFound(id.to_string()))
}

/// Living page by id, or [`PageError::NotFound`].
pub fn get_page_or_throw<'a>(
  worker: &'a DbWorker,
  id: &str,
) -> impl std::future::Future<Output = PageResult<Page>> + Send + 'a {
  let id = id.to_string();
  async move { run(worker, move |conn| get_page_or_throw_core(conn, &id)).await }
}

/// Fields for [`update_page_core`] (Bun's `fields` object). `version`
/// is the version the writer read — required, there is no unguarded
/// write. `icon`/`color`: outer `None` = omitted (untouched), inner
/// `None` = clear to unset.
#[derive(Debug, Clone, Default)]
pub struct UpdatePageCoreFields {
  pub title: Option<String>,
  pub content: Option<String>,
  pub page_type: Option<PageType>,
  pub search_content: Option<String>,
  pub icon: Option<Option<NoteIcon>>,
  pub color: Option<Option<NoteColor>>,
  pub is_template: Option<bool>,
  pub is_snippet: Option<bool>,
  pub version: i64,
}

/// Applies a partial update guarded by an optimistic lock: one
/// compare-and-swap `UPDATE … WHERE id = ? AND version = ?`, so a
/// superseded writer matches no row, changes nothing, and is reported
/// as [`PageError::VersionConflict`]. A request changing no field is a
/// no-op returning the stored page without writing or bumping.
/// Caller owns the transaction (Bun `updatePageCore`); the search row
/// is upserted in the same unit with `search_content` when supplied,
/// else the stored content (Bun's legacy fallback).
pub fn update_page_core(
  conn: &mut Connection,
  id: &str,
  fields: &UpdatePageCoreFields,
) -> PageResult<Option<Page>> {
  let Some(existing) = get_page_core(conn, id)? else {
    return Ok(None);
  };

  let mut sets: Vec<String> = Vec::new();
  let mut values: Vec<SqlValue> = Vec::new();
  if let Some(title) = &fields.title {
    sets.push("title = ?".to_string());
    values.push(SqlValue::Text(title.clone()));
  }
  if let Some(content) = &fields.content {
    sets.push("content = ?".to_string());
    values.push(SqlValue::Text(content.clone()));
  }
  if let Some(page_type) = &fields.page_type {
    // Typed enum: Bun's runtime `UnknownPageTypeError` guard is
    // subsumed (see `create_page_core`).
    sets.push("page_type = ?".to_string());
    values.push(SqlValue::Text(page_type.as_str().to_string()));
  }
  if let Some(icon) = &fields.icon {
    sets.push("icon = ?".to_string());
    values.push(match icon {
      Some(i) => SqlValue::Text(i.as_str().to_string()),
      None => SqlValue::Null,
    });
  }
  if let Some(color) = &fields.color {
    sets.push("color = ?".to_string());
    values.push(match color {
      Some(c) => SqlValue::Text(c.as_str().to_string()),
      None => SqlValue::Null,
    });
  }
  if let Some(is_template) = fields.is_template {
    sets.push("is_template = ?".to_string());
    values.push(SqlValue::Integer(if is_template { 1 } else { 0 }));
  }
  if let Some(is_snippet) = fields.is_snippet {
    sets.push("is_snippet = ?".to_string());
    values.push(SqlValue::Integer(if is_snippet { 1 } else { 0 }));
  }

  if sets.is_empty() {
    return Ok(Some(existing));
  }

  sets.push("updated_at = ?".to_string());
  values.push(SqlValue::Text(now_iso()));
  sets.push("version = version + 1".to_string());
  values.push(SqlValue::Text(id.to_string()));
  values.push(SqlValue::Integer(fields.version));

  let sql = format!("UPDATE pages SET {} WHERE id = ? AND version = ?", sets.join(", "));
  let changes = conn.execute(&sql, rusqlite::params_from_iter(values))?;
  if changes == 0 {
    // The row is still there (checked above on this serialized
    // connection), so zero changes means the version moved on.
    let actual = get_page_or_throw_core(conn, id)?.version;
    return Err(PageError::VersionConflict {
      expected: fields.version,
      actual,
    });
  }

  let updated = get_page_or_throw_core(conn, id)?;
  let indexed_content = fields.search_content.as_deref().unwrap_or(&updated.content);
  conn.execute(
    "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?) ON CONFLICT(page_id) DO UPDATE SET title = ?, content = ?",
    params![id, updated.title, indexed_content, updated.title, indexed_content],
  )?;
  Ok(Some(updated))
}

/// Transactional CAS update (Bun `updatePage` wrapper).
pub fn update_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  fields: UpdatePageCoreFields,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| update_page_core(c, &id, &fields))
    })
    .await
  }
}

/// Replaces only a page's search row, leaving the page (and its
/// version) untouched — re-indexing must not masquerade as a user
/// edit. A never-indexed living page gets a fresh row titled from the
/// page itself; a missing/trashed page gets none. No transaction
/// (Bun parity: two bare statements).
pub fn reindex_page_search_core(
  conn: &mut Connection,
  id: &str,
  search_content: &str,
) -> PageResult<()> {
  conn.execute(
    "UPDATE search_index SET content = ? WHERE page_id = ?",
    params![search_content, id],
  )?;
  conn.execute(
    "INSERT INTO search_index (page_id, title, content)
     SELECT id, title, ? FROM pages WHERE id = ? AND deleted_at IS NULL
     ON CONFLICT(page_id) DO UPDATE SET content = excluded.content",
    params![search_content, id],
  )?;
  Ok(())
}

/// Replaces only a page's search row (see core).
pub fn reindex_page_search<'a>(
  worker: &'a DbWorker,
  id: &str,
  search_content: &str,
) -> impl std::future::Future<Output = PageResult<()>> + Send + 'a {
  let id = id.to_string();
  let search_content = search_content.to_string();
  async move {
    run(worker, move |conn| {
      reindex_page_search_core(conn, &id, &search_content)
    })
    .await
  }
}

/// Duplicates a living page immediately after the source among the
/// same parent's living children (later siblings shift down, bumping
/// their `structure_version`). The copy keeps the source version,
/// icon and colour, but template/snippet flags are deliberately NOT
/// copied. Outgoing links are copied for rich pages inside the same
/// transaction, so a failed link copy rolls the whole duplicate back.
/// This core owns its `BEGIN IMMEDIATE`, exactly like Bun's
/// `duplicatePage` (which has no separate core/wrapper split).
pub fn duplicate_page_core(
  conn: &mut Connection,
  id: &str,
  search_content: Option<&str>,
) -> PageResult<Option<Page>> {
  let Some(source) = get_page_core(conn, id)? else {
    return Ok(None);
  };
  let new_id = Uuid::new_v4().to_string();
  let now = now_iso();
  let copy_title = format!("{} - Copy", source.title);

  conn.execute_batch("BEGIN IMMEDIATE")?;
  let inner: PageResult<()> = (|| {
    conn.execute(
      "UPDATE pages SET position = position + 1, structure_version = structure_version + 1 WHERE parent_id IS ? AND deleted_at IS NULL AND position > ?",
      params![source.parent_id, source.position],
    )?;
    conn.execute(
      "INSERT INTO pages
         (id, title, content, page_type, parent_id, position, created_at, updated_at, version, icon, color, is_template, is_snippet)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0)",
      params![
        new_id,
        copy_title,
        source.content,
        source.page_type.as_str(),
        source.parent_id,
        source.position + 1,
        now,
        now,
        source.version,
        source.icon.map(|i| i.as_str()),
        source.color.map(|c| c.as_str()),
      ],
    )?;
    conn.execute(
      "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)",
      params![new_id, copy_title, search_content.unwrap_or(&source.content)],
    )?;
    if source.page_type == PageType::Rich {
      copy_outgoing_links_core(conn, id, &new_id)?;
    }
    Ok(())
  })();
  match inner {
    Ok(()) => {
      conn.execute_batch("COMMIT")?;
    }
    Err(err) => {
      let _ = conn.execute_batch("ROLLBACK");
      return Err(err);
    }
  }
  Ok(Some(get_page_or_throw_core(conn, &new_id)?))
}

/// Duplicates a living page (see core). `search_content` is computed
/// by the service layer; `None` falls back to the stored content.
pub fn duplicate_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  search_content: Option<String>,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      duplicate_page_core(conn, &id, search_content.as_deref())
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Soft delete / restore / permanent delete
// ---------------------------------------------------------------------------

/// Soft-deletes a page and promotes its direct living children into
/// the deleted page's parent at the deleted page's former position,
/// preserving relative order. Everything (pre-delete revision, page
/// row, search row, outgoing links, child promotion) is written by
/// the caller's single transaction; `search_content` is supplied by
/// the service layer. Returns the captured revision id, or `None`
/// when the page does not (living-)exist.
pub fn soft_delete_page_core(
  conn: &mut Connection,
  id: &str,
  search_content: &str,
  actor: RecoveryActor,
) -> PageResult<Option<String>> {
  let Some(existing) = get_page_core(conn, id)? else {
    return Ok(None);
  };

  let now = now_iso();
  let children = list_child_refs_core(conn, Some(id))?;
  let parent_id = existing.parent_id.clone();

  // Promotion changes every child's parent_id, so exactly one
  // structure_version increment applies to each. The recorded value
  // is what the child's counter will be AFTER this deletion's sibling
  // reindex; restore uses it to tell an untouched child from a moved one.
  let mut children_snapshot: Vec<ChildSnapshot> = Vec::with_capacity(children.len());
  for child in &children {
    children_snapshot.push(ChildSnapshot {
      id: child.id.clone(),
      parent_id: id.to_string(),
      position: child.position,
      structure_version: get_structure_version_core(conn, &child.id)? + 1,
    });
  }
  let links_snapshot = list_outgoing_link_targets_core(conn, id)?;

  let revision_id = Uuid::new_v4().to_string();
  insert_revision_core(
    conn,
    &RevisionSnapshot {
      id: revision_id.clone(),
      page_id: id.to_string(),
      version: existing.version,
      title: existing.title.clone(),
      content: existing.content.clone(),
      page_type: existing.page_type,
      parent_id: existing.parent_id.clone(),
      position: existing.position,
      search_content: Some(search_content.to_string()),
      children_snapshot: Some(
        serde_json::to_string(&children_snapshot).map_err(|e| {
          PageError::Validation(format!("children snapshot serialisation failed: {e}"))
        })?,
      ),
      links_snapshot: Some(
        serde_json::to_string(&links_snapshot).map_err(|e| {
          PageError::Validation(format!("links snapshot serialisation failed: {e}"))
        })?,
      ),
      capture_kind: RevisionCaptureKind::BeforeSoftDelete,
      actor: Some(actor),
      captured_at: now.clone(),
      created_at: existing.created_at.clone(),
      icon: existing.icon,
      color: existing.color,
      is_template: existing.is_template,
      is_snippet: existing.is_snippet,
    },
  )?;

  // The deleted page is still living at this point, so exclude it
  // explicitly from its own parent's sibling list before inserting
  // the promoted children.
  let grandparent_siblings: Vec<String> = list_child_refs_core(conn, parent_id.as_deref())?
    .into_iter()
    .map(|s| s.id)
    .filter(|sibling_id| sibling_id != id)
    .collect();
  let insert_at = (existing.position.max(0) as usize).min(grandparent_siblings.len());
  let mut new_order: Vec<String> = Vec::with_capacity(grandparent_siblings.len() + children.len());
  new_order.extend_from_slice(&grandparent_siblings[..insert_at]);
  new_order.extend(children.iter().map(|c| c.id.clone()));
  new_order.extend_from_slice(&grandparent_siblings[insert_at..]);
  write_sibling_order(conn, parent_id.as_deref(), &new_order, None)?;

  conn.execute(
    "UPDATE pages SET deleted_at = ? WHERE id = ?",
    params![now, id],
  )?;
  conn.execute("DELETE FROM search_index WHERE page_id = ?", params![id])?;
  conn.execute("DELETE FROM page_links WHERE source_id = ?", params![id])?;

  Ok(Some(revision_id))
}

/// Transactional soft delete (Bun `softDeletePage` wrapper). Returns
/// whether a living page was trashed. The service wrapper additionally
/// logs the `page.trash` operation (Round B).
pub fn soft_delete_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  search_content: &str,
  actor: RecoveryActor,
) -> impl std::future::Future<Output = PageResult<bool>> + Send + 'a {
  let id = id.to_string();
  let search_content = search_content.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| {
        Ok(soft_delete_page_core(c, &id, &search_content, actor)?.is_some())
      })
    })
    .await
  }
}

/// All soft-deleted pages ordered by `deleted_at` descending (Bun has
/// no tie-break here; ties keep storage order). `total` is the count.
pub fn list_trashed_pages_core(conn: &mut Connection) -> PageResult<PageListResult> {
  let sql = format!(
    "SELECT {PAGE_COLUMNS} FROM pages WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC"
  );
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query([])?;
  let mut pages = Vec::new();
  while let Some(row) = rows.next()? {
    pages.push(row_to_page(row)?);
  }
  let total = pages.len() as i64;
  Ok(PageListResult { pages, total })
}

/// All soft-deleted pages, newest-deleted first.
pub fn list_trashed_pages<'a>(
  worker: &'a DbWorker,
) -> impl std::future::Future<Output = PageResult<PageListResult>> + Send + 'a {
  async move { run(worker, |conn| list_trashed_pages_core(conn)).await }
}

/// Options for [`restore_page_core`] (Bun `RestorePageOptions`).
/// `actor` is carried for parity; the core itself writes no operation
/// row (the service logs it, Round B).
#[derive(Debug, Clone)]
pub struct RestorePageCoreOptions {
  /// Present for the revision-backed path; absent for the legacy fallback.
  pub revision: Option<RevisionSnapshot>,
  /// Parsed snapshot arrays; the service validates them before this path.
  pub children: Option<Vec<ChildSnapshot>>,
  pub links: Option<Vec<String>>,
  /// Search text recomputed by the service under current attachment
  /// visibility; falls back to the snapshot text, then `''`.
  pub search_content: Option<String>,
  /// Overwrite icon/colour/flags with the revision's values (explicit
  /// undo only; a normal trash restore keeps the row's current values).
  pub restore_identity: bool,
  pub actor: RecoveryActor,
}

/// Restores a soft-deleted page. Path A (with revision) recovers row,
/// search row, links, original position and eligible children
/// (still living, still under the promotion parent, structure_version
/// still matching the post-promotion value). Path B (no revision,
/// pre-015 trash) recovers only the row and a best-effort search row;
/// nothing is fabricated. Caller owns the transaction. Returns the
/// restored living page, or `None` when missing/not trashed.
pub fn restore_page_core(
  conn: &mut Connection,
  id: &str,
  options: &RestorePageCoreOptions,
) -> PageResult<Option<Page>> {
  let Some(existing) = get_page_including_trashed(conn, id)? else {
    return Ok(None);
  };
  if existing.deleted_at.is_none() {
    return Ok(None);
  }

  let now = now_iso();

  if let Some(revision) = &options.revision {
    // --- Path A: revision-backed -------------------------------------------
    let mut target_parent_id = revision.parent_id.clone();
    if let Some(parent) = &target_parent_id {
      let parent_deleted: Option<Option<String>> = conn
        .query_row(
          "SELECT deleted_at FROM pages WHERE id = ?",
          params![parent],
          |row| row.get(0),
        )
        .optional()?;
      match parent_deleted {
        None => target_parent_id = None,
        Some(Some(_)) => target_parent_id = None,
        Some(None) => {}
      }
    }

    // The grandparent is the ORIGINAL parent, even if since deleted:
    // that is where the deletion promoted the children to.
    let promoted_parent_id = revision.parent_id.clone();

    // Eligibility MUST be decided before any structural write.
    let mut eligible: Vec<ChildSnapshot> = Vec::new();
    for child in options.children.as_deref().unwrap_or(&[]) {
      let row = conn
        .query_row(
          "SELECT parent_id, structure_version, deleted_at FROM pages WHERE id = ?",
          params![child.id],
          |row| {
            Ok((
              row.get::<_, Option<String>>(0)?,
              row.get::<_, Option<i64>>(1)?,
              row.get::<_, Option<String>>(2)?,
            ))
          },
        )
        .optional()?;
      let Some((child_parent, child_sv, child_deleted)) = row else {
        continue;
      };
      if child_deleted.is_some() {
        continue;
      }
      if child_parent != promoted_parent_id {
        continue;
      }
      if child_sv.unwrap_or(0) != child.structure_version {
        continue;
      }
      eligible.push(child.clone());
    }
    let eligible_ids: HashSet<&str> = eligible.iter().map(|c| c.id.as_str()).collect();
    let promoted_siblings: Vec<String> = list_child_refs_core(conn, promoted_parent_id.as_deref())?
      .into_iter()
      .map(|s| s.id)
      .filter(|sibling_id| !eligible_ids.contains(sibling_id.as_str()))
      .collect();

    let restore = RestoreOverride {
      id: id.to_string(),
      created_at: revision.created_at.clone(),
      updated_at: now.clone(),
    };
    if target_parent_id == promoted_parent_id {
      // One ordered rewrite: remove children, make room for the page.
      let insert_at = (revision.position.max(0) as usize).min(promoted_siblings.len());
      let mut page_order: Vec<String> = Vec::with_capacity(promoted_siblings.len() + 1);
      page_order.extend_from_slice(&promoted_siblings[..insert_at]);
      page_order.push(id.to_string());
      page_order.extend_from_slice(&promoted_siblings[insert_at..]);
      write_sibling_order(conn, target_parent_id.as_deref(), &page_order, Some(&restore))?;
    } else {
      write_sibling_order(conn, promoted_parent_id.as_deref(), &promoted_siblings, None)?;
      let siblings: Vec<String> = list_child_refs_core(conn, target_parent_id.as_deref())?
        .into_iter()
        .map(|s| s.id)
        .collect();
      let insert_at = (revision.position.max(0) as usize).min(siblings.len());
      let mut page_order: Vec<String> = Vec::with_capacity(siblings.len() + 1);
      page_order.extend_from_slice(&siblings[..insert_at]);
      page_order.push(id.to_string());
      page_order.extend_from_slice(&siblings[insert_at..]);
      write_sibling_order(conn, target_parent_id.as_deref(), &page_order, Some(&restore))?;
    }

    let restored_search = options
      .search_content
      .clone()
      .or_else(|| revision.search_content.clone())
      .unwrap_or_default();
    conn.execute(
      "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)
       ON CONFLICT(page_id) DO UPDATE SET title = excluded.title, content = excluded.content",
      params![id, revision.title, restored_search],
    )?;
    replace_outgoing_links_core(conn, id, options.links.as_deref().unwrap_or(&[]))?;

    if options.restore_identity {
      conn.execute(
        "UPDATE pages SET icon = ?, color = ?, is_template = ?, is_snippet = ? WHERE id = ?",
        params![
          revision.icon.map(|i| i.as_str()),
          revision.color.map(|c| c.as_str()),
          if revision.is_template { 1 } else { 0 },
          if revision.is_snippet { 1 } else { 0 },
          id,
        ],
      )?;
    }

    // Insert eligible children under the restored page in recorded order.
    let mut child_order: Vec<String> = list_child_refs_core(conn, Some(id))?
      .into_iter()
      .map(|s| s.id)
      .collect();
    let mut sorted_eligible = eligible;
    sorted_eligible.sort_by_key(|c| c.position);
    for child in &sorted_eligible {
      let child_at = (child.position.max(0) as usize).min(child_order.len());
      child_order.insert(child_at, child.id.clone());
    }
    write_sibling_order(conn, Some(id), &child_order, None)?;
  } else {
    // --- Path B: legacy fallback -------------------------------------------
    let mut target_parent_id = existing.parent_id.clone();
    if let Some(parent) = &target_parent_id {
      let parent_deleted: Option<Option<String>> = conn
        .query_row(
          "SELECT deleted_at FROM pages WHERE id = ?",
          params![parent],
          |row| row.get(0),
        )
        .optional()?;
      match parent_deleted {
        None => target_parent_id = None,
        Some(Some(_)) => target_parent_id = None,
        Some(None) => {}
      }
    }
    let mut siblings: Vec<String> = list_child_refs_core(conn, target_parent_id.as_deref())?
      .into_iter()
      .map(|s| s.id)
      .collect();
    siblings.push(id.to_string());
    let restore = RestoreOverride {
      id: id.to_string(),
      created_at: existing.created_at.clone(),
      updated_at: now,
    };
    write_sibling_order(conn, target_parent_id.as_deref(), &siblings, Some(&restore))?;
    let search_content = options
      .search_content
      .clone()
      .unwrap_or_else(|| existing.content.clone());
    conn.execute(
      "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)
       ON CONFLICT(page_id) DO UPDATE SET title = excluded.title, content = excluded.content",
      params![id, existing.title, search_content],
    )?;
  }

  get_page_core(conn, id)
}

/// Transactional restore (Bun `restorePage` wrapper).
pub fn restore_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  options: RestorePageCoreOptions,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| restore_page_core(c, &id, &options))
    })
    .await
  }
}

/// Options for [`restore_living_page_core`].
#[derive(Debug, Clone)]
pub struct RestoreLivingPageCoreOptions {
  pub revision: RevisionSnapshot,
  pub links: Vec<String>,
  pub search_content: String,
}

/// Undoes a LIVING page's last change from a prior revision: content
/// fields, original parent/position and `created_at` come from the
/// revision, search is re-indexed, outgoing links replaced, `version`
/// bumped. No `deleted_at` handling and no child re-parenting — the
/// page never left the tree. Caller owns the transaction (Bun has no
/// wrapper for this core; the service owns the tx). Returns `None`
/// when the page is missing or not living.
pub fn restore_living_page_core(
  conn: &mut Connection,
  id: &str,
  options: &RestoreLivingPageCoreOptions,
) -> PageResult<Option<Page>> {
  let existing_row: Option<(Option<String>, Option<String>)> = conn
    .query_row(
      "SELECT parent_id, deleted_at FROM pages WHERE id = ?",
      params![id],
      |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()?;
  let Some((origin_parent_id, deleted_at)) = existing_row else {
    return Ok(None);
  };
  if deleted_at.is_some() {
    return Ok(None);
  }

  let revision = &options.revision;
  let now = now_iso();

  let mut target_parent_id = revision.parent_id.clone();
  if let Some(parent) = &target_parent_id {
    let parent_deleted: Option<Option<String>> = conn
      .query_row(
        "SELECT deleted_at FROM pages WHERE id = ?",
        params![parent],
        |row| row.get(0),
      )
      .optional()?;
    match parent_deleted {
      None => target_parent_id = None,
      Some(Some(_)) => target_parent_id = None,
      Some(None) => {}
    }
  }

  // Make room at the target level (page already living: exclude it first).
  let target_siblings: Vec<String> = list_child_refs_core(conn, target_parent_id.as_deref())?
    .into_iter()
    .map(|s| s.id)
    .filter(|sibling_id| sibling_id != id)
    .collect();
  let insert_at = (revision.position.max(0) as usize).min(target_siblings.len());
  let mut page_order: Vec<String> = Vec::with_capacity(target_siblings.len() + 1);
  page_order.extend_from_slice(&target_siblings[..insert_at]);
  page_order.push(id.to_string());
  page_order.extend_from_slice(&target_siblings[insert_at..]);
  write_sibling_order(conn, target_parent_id.as_deref(), &page_order, None)?;

  // A parent change leaves a hole in the origin sibling list; compact it.
  if origin_parent_id != target_parent_id {
    let origin_siblings: Vec<String> =
      list_child_refs_core(conn, origin_parent_id.as_deref())?
        .into_iter()
        .map(|s| s.id)
        .filter(|sibling_id| sibling_id != id)
        .collect();
    write_sibling_order(conn, origin_parent_id.as_deref(), &origin_siblings, None)?;
  }

  conn.execute(
    "UPDATE pages
     SET title = ?, content = ?, page_type = ?, icon = ?, color = ?,
         is_template = ?, is_snippet = ?,
         created_at = ?, updated_at = ?, version = version + 1
     WHERE id = ?",
    params![
      revision.title,
      revision.content,
      revision.page_type.as_str(),
      revision.icon.map(|i| i.as_str()),
      revision.color.map(|c| c.as_str()),
      if revision.is_template { 1 } else { 0 },
      if revision.is_snippet { 1 } else { 0 },
      revision.created_at,
      now,
      id,
    ],
  )?;
  conn.execute(
    "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)
     ON CONFLICT(page_id) DO UPDATE SET title = excluded.title, content = excluded.content",
    params![id, revision.title, options.search_content],
  )?;
  replace_outgoing_links_core(conn, id, &options.links)?;

  get_page_core(conn, id)
}

/// Permanently deletes a soft-deleted page: revision history and
/// operations for the page are purged, one metadata-only
/// `page.permanent_delete` event is recorded, then the search row and
/// page row go. Caller owns the transaction. Returns false when the
/// page is missing or still living.
pub fn permanently_delete_page_core(
  conn: &mut Connection,
  id: &str,
  actor: RecoveryActor,
) -> PageResult<bool> {
  let existing_deleted: Option<Option<String>> = conn
    .query_row(
      "SELECT deleted_at FROM pages WHERE id = ?",
      params![id],
      |row| row.get(0),
    )
    .optional()?;
  match existing_deleted {
    None => return Ok(false),
    Some(None) => return Ok(false),
    Some(Some(_)) => {}
  }

  conn.execute("DELETE FROM page_revisions WHERE page_id = ?", params![id])?;
  conn.execute(
    "DELETE FROM operation_log WHERE target_page_id = ?",
    params![id],
  )?;
  insert_operation_core(
    conn,
    &OperationRecord {
      id: Uuid::new_v4().to_string(),
      operation_kind: OperationKind::PagePermanentDelete,
      target_page_id: Some(id.to_string()),
      target_attachment_id: None,
      before_revision_id: None,
      after_revision_id: None,
      actor: Some(actor),
      status: OperationStatus::Committed,
      created_at: now_iso(),
    },
  )?;
  conn.execute("DELETE FROM search_index WHERE page_id = ?", params![id])?;
  conn.execute("DELETE FROM pages WHERE id = ?", params![id])?;
  Ok(true)
}

/// Transactional permanent delete (Bun `permanentlyDeletePage` wrapper).
pub fn permanently_delete_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  actor: RecoveryActor,
) -> impl std::future::Future<Output = PageResult<bool>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| permanently_delete_page_core(c, &id, actor))
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Listing and LIKE search
// ---------------------------------------------------------------------------

/// Escapes `\`, `%` and `_` for a `LIKE … ESCAPE '\'` pattern (Bun
/// `escapeLikeTerm`): wildcards in the search term match literally.
fn escape_like_term(term: &str) -> String {
  let mut out = String::with_capacity(term.len());
  for ch in term.chars() {
    if matches!(ch, '\\' | '%' | '_') {
      out.push('\\');
    }
    out.push(ch);
  }
  out
}

/// Lists living pages, newest-updated first, optionally filtered by a
/// `LIKE` substring over `search_index` title/content and/or the
/// template/snippet flags. Trashed pages are excluded by every branch.
/// The `rowid` tie-break on `updated_at` is copied verbatim from Bun,
/// including its caveat: `rowid` is not preserved by `VACUUM INTO`, so
/// pages sharing a millisecond timestamp can reorder across a backup
/// restore (content unaffected; see docs/BACKUP_PLAN.md 3.3). SQLite
/// `LIKE` is ASCII case-insensitive by default, as in Bun.
pub fn list_pages_core(
  conn: &mut Connection,
  options: &ListPagesOptions,
) -> PageResult<PageListResult> {
  let mut flag_conditions: Vec<&str> = Vec::new();
  if options.template {
    flag_conditions.push("is_template = 1");
  }
  if options.snippet {
    flag_conditions.push("is_snippet = 1");
  }
  let flag_suffix = if flag_conditions.is_empty() {
    String::new()
  } else {
    format!(" AND {}", flag_conditions.join(" AND "))
  };

  let search_term = options.search.as_deref().map(js_trim).filter(|t| !t.is_empty());
  if let Some(term) = search_term {
    let like_term = format!("%{}%", escape_like_term(term));
    let sql = format!(
      "SELECT p.id, p.title, p.content, p.page_type, p.parent_id, p.position, p.created_at, p.updated_at, p.deleted_at, p.version, p.icon, p.color, p.is_template, p.is_snippet, p.structure_version
       FROM pages p INNER JOIN search_index si ON si.page_id = p.id
       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\'){flag_suffix}
       ORDER BY p.updated_at DESC, p.rowid DESC LIMIT ? OFFSET ?"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![like_term, like_term, options.limit, options.offset])?;
    let mut pages = Vec::new();
    while let Some(row) = rows.next()? {
      pages.push(row_to_page(row)?);
    }
    let count_sql = format!(
      "SELECT COUNT(*) as count FROM pages p INNER JOIN search_index si ON si.page_id = p.id
       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\'){flag_suffix}"
    );
    let total: i64 = conn.query_row(&count_sql, params![like_term, like_term], |row| row.get(0))?;
    return Ok(PageListResult { pages, total });
  }

  let sql = format!(
    "SELECT {PAGE_COLUMNS} FROM pages WHERE deleted_at IS NULL{flag_suffix} ORDER BY updated_at DESC, rowid DESC LIMIT ? OFFSET ?"
  );
  let mut stmt = conn.prepare(&sql)?;
  let mut rows = stmt.query(params![options.limit, options.offset])?;
  let mut pages = Vec::new();
  while let Some(row) = rows.next()? {
    pages.push(row_to_page(row)?);
  }
  let count_sql = format!("SELECT COUNT(*) as count FROM pages WHERE deleted_at IS NULL{flag_suffix}");
  let total: i64 = conn.query_row(&count_sql, [], |row| row.get(0))?;
  Ok(PageListResult { pages, total })
}

/// Lists living pages (see core). Backlink counts are merged by the
/// service layer (Round B), not here.
pub fn list_pages<'a>(
  worker: &'a DbWorker,
  options: &ListPagesOptions,
) -> impl std::future::Future<Output = PageResult<PageListResult>> + Send + 'a {
  let options = options.clone();
  async move { run(worker, move |conn| list_pages_core(conn, &options)).await }
}

// ---------------------------------------------------------------------------
// Hierarchy primitives (caller owns the transaction, as in Bun)
// ---------------------------------------------------------------------------

/// Living parent id of a page: outer `None` = missing/trashed,
/// `Some(None)` = root, `Some(Some(id))` = parent. (Bun returns
/// `string | null | undefined` with the same three states; empty-string
/// parents read as root via Bun's `|| null`.)
pub fn get_parent_id_core(
  conn: &mut Connection,
  page_id: &str,
) -> PageResult<Option<Option<String>>> {
  let mut stmt =
    conn.prepare("SELECT parent_id FROM pages WHERE id = ? AND deleted_at IS NULL")?;
  let row = stmt
    .query_row(params![page_id], |row| row.get::<_, Option<String>>(0))
    .optional()?;
  Ok(row.map(|parent| parent.filter(|s| !s.is_empty())))
}

/// Living parent id of a page (see core).
pub fn get_parent_id<'a>(
  worker: &'a DbWorker,
  page_id: &str,
) -> impl std::future::Future<Output = PageResult<Option<Option<String>>>> + Send + 'a {
  let page_id = page_id.to_string();
  async move { run(worker, move |conn| get_parent_id_core(conn, &page_id)).await }
}

/// Living children of a parent (`None` = roots), ordered by position
/// then rowid. The `rowid` tie-break (copied verbatim, with Bun's
/// caveat) is not preserved by `VACUUM INTO`; every writer of
/// `position` sits inside `BEGIN IMMEDIATE`, so ties do not occur in
/// practice. See docs/BACKUP_PLAN.md 3.3.
pub fn list_child_refs_core(
  conn: &mut Connection,
  parent_id: Option<&str>,
) -> PageResult<Vec<SiblingRef>> {
  let mut out = Vec::new();
  match parent_id {
    None => {
      let mut stmt = conn.prepare(
        "SELECT id, position FROM pages WHERE parent_id IS NULL AND deleted_at IS NULL ORDER BY position, rowid",
      )?;
      let mapped = stmt.query_map([], |row| {
        Ok(SiblingRef {
          id: row.get(0)?,
          position: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
        })
      })?;
      for row in mapped {
        out.push(row?);
      }
    }
    Some(parent) => {
      let mut stmt = conn.prepare(
        "SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position, rowid",
      )?;
      let mapped = stmt.query_map(params![parent], |row| {
        Ok(SiblingRef {
          id: row.get(0)?,
          position: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
        })
      })?;
      for row in mapped {
        out.push(row?);
      }
    }
  }
  Ok(out)
}

/// Living children of a parent, ordered by position then rowid.
pub fn list_child_refs<'a>(
  worker: &'a DbWorker,
  parent_id: Option<&str>,
) -> impl std::future::Future<Output = PageResult<Vec<SiblingRef>>> + Send + 'a {
  let parent_id = parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      list_child_refs_core(conn, parent_id.as_deref())
    })
    .await
  }
}

/// Rewrites sibling positions to contiguous 0..n-1. A row whose
/// position actually changes also increments `structure_version`.
/// `skip_id` is placed without the bump (its parent change already
/// bumped it in the same transaction) — but still written, exactly
/// as Bun writes it unconditionally.
fn reindex_siblings(
  conn: &mut Connection,
  siblings: &[SiblingRef],
  skip_id: Option<&str>,
) -> PageResult<()> {
  for (index, sibling) in siblings.iter().enumerate() {
    if Some(sibling.id.as_str()) == skip_id {
      conn.execute(
        "UPDATE pages SET position = ? WHERE id = ?",
        params![index as i64, sibling.id],
      )?;
      continue;
    }
    let current: Option<Option<i64>> = conn
      .query_row(
        "SELECT position FROM pages WHERE id = ?",
        params![sibling.id],
        |row| row.get(0),
      )
      .optional()?;
    let Some(Some(position)) = current else {
      continue;
    };
    if position == index as i64 {
      continue;
    }
    conn.execute(
      "UPDATE pages SET position = ?, structure_version = structure_version + 1 WHERE id = ?",
      params![index as i64, sibling.id],
    )?;
  }
  Ok(())
}

/// Extra columns for the page re-entering the tree on restore.
struct RestoreOverride {
  id: String,
  created_at: String,
  updated_at: String,
}

/// Writes an exact sibling order at `parent_id`, making room and
/// compacting in one pass. Every row whose parent or position changes
/// gets one `structure_version` increment. `restore` supplies the
/// re-entering page's original `created_at` (never the restore time),
/// clears `deleted_at` and bumps `version`.
fn write_sibling_order(
  conn: &mut Connection,
  parent_id: Option<&str>,
  ordered_ids: &[String],
  restore: Option<&RestoreOverride>,
) -> PageResult<()> {
  for (index, id) in ordered_ids.iter().enumerate() {
    let row: Option<(Option<String>, Option<i64>)> = conn
      .query_row(
        "SELECT parent_id, position FROM pages WHERE id = ?",
        params![id],
        |row| Ok((row.get(0)?, row.get(1)?)),
      )
      .optional()?;
    let Some((row_parent, row_position)) = row else {
      continue;
    };
    let is_restored = restore.map(|r| r.id == *id).unwrap_or(false);
    let parent_changed = row_parent.as_deref() != parent_id;
    let position_changed = row_position.unwrap_or(0) != index as i64;
    if !is_restored && !parent_changed && !position_changed {
      continue;
    }

    let mut sets: Vec<String> = vec!["parent_id = ?".to_string(), "position = ?".to_string()];
    let mut values: Vec<SqlValue> = vec![
      match parent_id {
        Some(p) => SqlValue::Text(p.to_string()),
        None => SqlValue::Null,
      },
      SqlValue::Integer(index as i64),
    ];
    if parent_changed || position_changed {
      sets.push("structure_version = structure_version + 1".to_string());
    }
    if is_restored {
      let restore = restore.expect("is_restored implies restore is Some");
      sets.push("deleted_at = NULL".to_string());
      sets.push("created_at = ?".to_string());
      sets.push("updated_at = ?".to_string());
      sets.push("version = version + 1".to_string());
      values.push(SqlValue::Text(restore.created_at.clone()));
      values.push(SqlValue::Text(restore.updated_at.clone()));
    }
    values.push(SqlValue::Text(id.clone()));
    let sql = format!("UPDATE pages SET {} WHERE id = ?", sets.join(", "));
    conn.execute(&sql, rusqlite::params_from_iter(values))?;
  }
  Ok(())
}

fn hierarchy_error(message: &str, status: u16) -> PageError {
  PageError::Hierarchy {
    message: message.to_string(),
    status,
  }
}

/// Moves a living page to `new_parent_id` at `new_position` (final
/// zero-based index after removing the page from its origin siblings;
/// clamped to the destination end when oversized) inside the CALLER's
/// transaction. Rejects self-moves and moves into own descendants;
/// the visited-ID walk also trips safely on corrupted cycles, with a
/// 10,000-step integrity ceiling — all verbatim from Bun.
pub fn move_page_core(
  conn: &mut Connection,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> PageResult<MovePageResult> {
  if get_page_core(conn, page_id)?.is_none() {
    return Err(hierarchy_error("Page not found", 404));
  }

  if let Some(parent) = new_parent_id {
    if get_page_core(conn, parent)?.is_none() {
      return Err(hierarchy_error("Parent page not found", 404));
    }
  }

  if new_parent_id == Some(page_id) {
    return Err(hierarchy_error("Cannot move a page into itself", 400));
  }

  if new_parent_id.is_some() {
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(page_id.to_string());
    let mut cursor: Option<String> = new_parent_id.map(str::to_string);
    let mut steps: i64 = 0;
    while let Some(current) = cursor {
      if visited.contains(&current) {
        return Err(hierarchy_error(
          "Cannot move a page into itself or its descendants",
          400,
        ));
      }
      visited.insert(current.clone());
      let next = get_parent_id_core(conn, &current)?;
      let Some(next) = next else {
        return Err(hierarchy_error("Parent page not found", 404));
      };
      cursor = next;
      steps += 1;
      if steps > 10_000 {
        return Err(hierarchy_error("Hierarchy integrity failure", 500));
      }
    }
  }

  let origin_parent_id = get_parent_id_core(conn, page_id)?.unwrap_or(None);
  let origin_siblings = list_child_refs_core(conn, origin_parent_id.as_deref())?;
  let without_page: Vec<SiblingRef> = origin_siblings
    .into_iter()
    .filter(|s| s.id != page_id)
    .collect();

  let same_parent = origin_parent_id.as_deref() == new_parent_id;
  let mut destination_siblings: Vec<SiblingRef> = if same_parent {
    without_page.clone()
  } else {
    list_child_refs_core(conn, new_parent_id)?
  };

  let clamped = new_position.max(0).min(destination_siblings.len() as i64);
  destination_siblings.insert(
    clamped as usize,
    SiblingRef {
      id: page_id.to_string(),
      position: clamped,
    },
  );

  if !same_parent {
    // The parent change is one structural mutation; the subsequent
    // position write for the same page must not bump the counter twice.
    conn.execute(
      "UPDATE pages SET parent_id = ?, updated_at = ?, version = version + 1, structure_version = structure_version + 1 WHERE id = ?",
      params![new_parent_id, now_iso(), page_id],
    )?;
    reindex_siblings(conn, &without_page, None)?;
    reindex_siblings(conn, &destination_siblings, Some(page_id))?;
  } else {
    reindex_siblings(conn, &destination_siblings, None)?;
  }

  let moved_page = get_page_or_throw_core(conn, page_id)?;
  let final_origin_siblings = if same_parent {
    destination_siblings.clone()
  } else {
    list_child_refs_core(conn, origin_parent_id.as_deref())?
  };

  Ok(MovePageResult {
    page: moved_page,
    origin_parent_id: origin_parent_id.clone(),
    origin_siblings: if same_parent {
      destination_siblings.clone()
    } else {
      final_origin_siblings
    },
    destination_parent_id: new_parent_id.map(str::to_string),
    destination_siblings,
  })
}

/// Transactionally moves a living page (see core). Rolls back
/// completely on any failure.
pub fn move_page<'a>(
  worker: &'a DbWorker,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> impl std::future::Future<Output = PageResult<MovePageResult>> + Send + 'a {
  let page_id = page_id.to_string();
  let new_parent_id = new_parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| {
        move_page_core(c, &page_id, new_parent_id.as_deref(), new_position)
      })
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Internal page links (backlink index)
// ---------------------------------------------------------------------------

/// Replaces a page's outgoing internal-link set atomically. Called on
/// every successful Rich Note content save (service layer, Round B);
/// targets may reference deleted pages (broken links), so no existence
/// check and no FK constraint apply. Caller owns the transaction.
pub fn replace_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
  target_ids: &[String],
) -> PageResult<()> {
  conn.execute(
    "DELETE FROM page_links WHERE source_id = ?",
    params![source_id],
  )?;
  for target_id in target_ids {
    conn.execute(
      "INSERT OR IGNORE INTO page_links (source_id, target_id) VALUES (?, ?)",
      params![source_id, target_id],
    )?;
  }
  Ok(())
}

/// Copies outgoing links to a duplicated page (duplicate fidelity).
/// Caller owns the transaction (the duplicate core does).
pub fn copy_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
  new_id: &str,
) -> PageResult<()> {
  conn.execute(
    "INSERT OR IGNORE INTO page_links (source_id, target_id) SELECT ?, target_id FROM page_links WHERE source_id = ?",
    params![new_id, source_id],
  )?;
  Ok(())
}

/// Living pages that link to `target_id`, newest-modified first.
pub fn list_backlinks_core(conn: &mut Connection, target_id: &str) -> PageResult<Vec<BacklinkRef>> {
  let mut stmt = conn.prepare(
    "SELECT p.id, p.title, p.updated_at FROM page_links pl
     INNER JOIN pages p ON p.id = pl.source_id
     WHERE pl.target_id = ? AND p.deleted_at IS NULL
     ORDER BY p.updated_at DESC",
  )?;
  let mapped = stmt.query_map(params![target_id], |row| {
    Ok(BacklinkRef {
      id: row.get(0)?,
      title: row.get(1)?,
      updated_at: row.get(2)?,
    })
  })?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Living pages that link to `target_id`, newest-modified first.
/// (Snippets are added by the service layer, Round B.)
pub fn list_backlinks<'a>(
  worker: &'a DbWorker,
  target_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<BacklinkRef>>> + Send + 'a {
  let target_id = target_id.to_string();
  async move { run(worker, move |conn| list_backlinks_core(conn, &target_id)).await }
}

/// Living pages that this page links to (outgoing relationships).
pub fn list_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
) -> PageResult<Vec<BacklinkRef>> {
  let mut stmt = conn.prepare(
    "SELECT p.id, p.title, p.updated_at FROM page_links pl
     INNER JOIN pages p ON p.id = pl.target_id
     WHERE pl.source_id = ? AND p.deleted_at IS NULL
     ORDER BY p.updated_at DESC",
  )?;
  let mapped = stmt.query_map(params![source_id], |row| {
    Ok(BacklinkRef {
      id: row.get(0)?,
      title: row.get(1)?,
      updated_at: row.get(2)?,
    })
  })?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Living pages that this page links to.
pub fn list_outgoing_links<'a>(
  worker: &'a DbWorker,
  source_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<BacklinkRef>>> + Send + 'a {
  let source_id = source_id.to_string();
  async move { run(worker, move |conn| list_outgoing_links_core(conn, &source_id)).await }
}

/// Incoming-link counts for a set of target pages, from ONE aggregate
/// query per 500-id chunk over the `idx_page_links_target` index —
/// never one lookup per row. Only living sources count. Targets with
/// no incoming links are absent from the map; callers default to 0.
/// An empty id list issues no query at all.
pub fn count_backlinks_by_target_core(
  conn: &mut Connection,
  target_ids: &[String],
) -> PageResult<HashMap<String, i64>> {
  let mut counts: HashMap<String, i64> = HashMap::new();
  if target_ids.is_empty() {
    return Ok(counts);
  }
  let mut seen: HashSet<&str> = HashSet::new();
  let mut unique: Vec<&str> = Vec::new();
  for id in target_ids {
    if seen.insert(id.as_str()) {
      unique.push(id.as_str());
    }
  }
  for chunk in unique.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(", ");
    let sql = format!(
      "SELECT pl.target_id AS target_id, COUNT(*) AS c FROM page_links pl
       INNER JOIN pages p ON p.id = pl.source_id
       WHERE pl.target_id IN ({placeholders}) AND p.deleted_at IS NULL
       GROUP BY pl.target_id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in mapped {
      let (target_id, count) = row?;
      counts.insert(target_id, count);
    }
  }
  Ok(counts)
}

/// Incoming-link counts for a set of target pages (see core).
pub fn count_backlinks_by_target<'a>(
  worker: &'a DbWorker,
  target_ids: &[String],
) -> impl std::future::Future<Output = PageResult<HashMap<String, i64>>> + Send + 'a {
  let target_ids = target_ids.to_vec();
  async move {
    run(worker, move |conn| {
      count_backlinks_by_target_core(conn, &target_ids)
    })
    .await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A failed `COMMIT` (here: a deferred foreign key checked at commit
  /// time, no fault injection needed) must roll back so the connection
  /// is not left inside a transaction, and must stay usable.
  #[test]
  fn commit_failure_rolls_back_and_leaves_connection_usable() {
    let mut conn = Connection::open_in_memory().expect("in-memory connection");
    conn
      .execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE parent (id TEXT PRIMARY KEY);
         CREATE TABLE child (
           id TEXT PRIMARY KEY,
           parent_id TEXT REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED
         );",
      )
      .expect("schema");

    let result = with_immediate_tx(&mut conn, |c| {
      c.execute("INSERT INTO child VALUES ('c1', 'missing')", [])?;
      Ok(())
    });
    assert!(result.is_err(), "deferred FK violation must fail the COMMIT");
    assert!(
      conn.is_autocommit(),
      "connection must not be left inside a transaction after a failed COMMIT"
    );

    // The rolled-back row is gone and the connection accepts new work.
    let child_count: i64 = conn
      .query_row("SELECT COUNT(*) FROM child", [], |row| row.get(0))
      .expect("count after rollback");
    assert_eq!(child_count, 0);
    conn
      .execute("INSERT INTO parent VALUES ('p1')", [])
      .expect("insert parent after rollback");
    conn
      .execute("INSERT INTO child VALUES ('c1', 'p1')", [])
      .expect("insert child after rollback");
  }

  /// The ordinary error path still rolls back (existing tx behaviour).
  #[test]
  fn closure_error_rolls_back() {
    let mut conn = Connection::open_in_memory().expect("in-memory connection");
    conn
      .execute_batch("CREATE TABLE t (id TEXT PRIMARY KEY);")
      .expect("schema");
    let result: PageResult<()> = with_immediate_tx(&mut conn, |c| {
      c.execute("INSERT INTO t VALUES ('x')", [])?;
      Err(PageError::Validation("boom".to_string()))
    });
    assert!(result.is_err());
    assert!(conn.is_autocommit());
    let count: i64 = conn
      .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
      .expect("count after rollback");
    assert_eq!(count, 0);
  }
}
