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

use super::models::{
  accepted_document_format_for, to_ai_attachment_summary, AttachmentKind, AttachmentRecord,
  AttachmentResult, AttachmentVisibility, AiAttachmentSummary, ImportSourceRecord, MS_PER_DAY,
};
use super::repo::{
  self, AttachmentBytes,
};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use crate::features::pages::models::{
  OperationKind, OperationRecord, OperationStatus, PageError, RecoveryActor,
};
use crate::features::pages::service::{
  attachment_ids_in_content, page_ids_referencing_attachment_core,
  reindex_pages_referencing_attachment_core,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Local-client actor for route-driven attachment operations
/// (`LOCAL_CLIENT_ACTOR`, `attachment-operations.ts:15`).
pub const LOCAL_CLIENT_ACTOR: RecoveryActor = RecoveryActor::LocalClient;
/// Startup-sweep actor (`SYSTEM_ACTOR`, `attachment-operations.ts:16`).
pub const SYSTEM_ACTOR: RecoveryActor = RecoveryActor::System;

impl From<PageError> for super::models::AttachmentError {
  fn from(err: PageError) -> Self {
    match err {
      PageError::Database(core) => super::models::AttachmentError::Database(core),
      other => super::models::AttachmentError::Database(CoreError::Config(other.to_string())),
    }
  }
}

/// Records one committed attachment recovery operation inside the
/// caller's transaction (`logAttachmentOperation`). Attachment
/// operations carry no revision references.
pub fn log_attachment_operation_core(
  conn: &mut Connection,
  kind: OperationKind,
  attachment_id: &str,
  actor: RecoveryActor,
) -> AttachmentResult<()> {
  crate::features::pages::repo::insert_operation_core(
    conn,
    &OperationRecord {
      id: Uuid::new_v4().to_string(),
      operation_kind: kind,
      target_page_id: None,
      target_attachment_id: Some(attachment_id.to_string()),
      before_revision_id: None,
      after_revision_id: None,
      actor: Some(actor),
      status: OperationStatus::Committed,
      created_at: crate::features::pages::repo::now_iso(),
    },
  )?;
  Ok(())
}

/// Bun `toResponse` (`attachment-routes.ts:797-815`): the metadata shape
/// the trash list and the restore route answer with. `deletedAt` is
/// null for a living attachment; set only for trashed rows.
pub fn to_response_value(record: &AttachmentRecord) -> Value {
  let signatureless = record.kind == AttachmentKind::Document
    && accepted_document_format_for(Some(&record.mime_type))
      .map(|format| format.signatureless)
      .unwrap_or(false);
  json!({
    "id": record.id,
    "url": format!("/api/attachments/{}", record.id),
    "mimeType": record.mime_type,
    "byteSize": record.byte_size,
    "kind": record.kind.as_str(),
    "signatureless": signatureless,
    "originalName": record.original_name,
    "deletedAt": record.deleted_at,
  })
}

/// One bounded window of the living list plus the full matching count
/// (`GET /api/attachments`, `attachment-routes.ts:309-347`).
pub async fn list_living_page(
  worker: &DbWorker,
  limit: i64,
  offset: i64,
) -> AttachmentResult<(Vec<AiAttachmentSummary>, i64)> {
  repo::run(worker, move |conn| {
    let records = repo::list_attachments_page_core(
      conn,
      limit,
      offset,
      AttachmentVisibility::Living,
    )?;
    let total = repo::count_attachments_core(conn, AttachmentVisibility::Living)?;
    Ok((
      records.iter().map(to_ai_attachment_summary).collect(),
      total,
    ))
  })
  .await
}

/// The trash list (`GET /api/attachments/trash`): soft-deleted rows
/// only, newest first.
pub async fn list_trashed(worker: &DbWorker) -> AttachmentResult<Vec<AttachmentRecord>> {
  repo::run(worker, |conn| {
    repo::list_attachments_core(conn, AttachmentVisibility::Trashed)
  })
  .await
}

/// A living attachment's metadata by id, or `None`.
pub async fn get_living(
  worker: &DbWorker,
  id: &str,
) -> AttachmentResult<Option<AttachmentRecord>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::get_attachment_core(conn, &id, AttachmentVisibility::Living)
  })
  .await
}

/// The stored blob length of a living attachment, or `None` when missing or
/// NULL (legacy signature-less row).
pub async fn get_byte_size(
  worker: &DbWorker,
  id: &str,
) -> AttachmentResult<Option<i64>> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::get_attachment_byte_size_core(conn, &id)).await
}

/// A living attachment with its stored bytes, for the download/view
/// routes. `bytes.blob_len` is `None` exactly when Bun's stream would
/// be `null` (legacy NULL-data row) — the route answers 404.
pub struct AttachmentDownload {
  pub record: AttachmentRecord,
  pub bytes: AttachmentBytes,
}

/// The download/view read: living record plus bytes in one closure.
pub async fn get_download(
  worker: &DbWorker,
  id: &str,
) -> AttachmentResult<Option<AttachmentDownload>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(record) = repo::get_attachment_core(conn, &id, AttachmentVisibility::Living)?
    else {
      return Ok(None);
    };
    let bytes = repo::get_attachment_bytes_core(conn, &id, AttachmentVisibility::Living)?
      .expect("the row was just read on this connection");
    Ok(Some(AttachmentDownload { record, bytes }))
  })
  .await
}

/// The living attachments a page references, in the page's own order
/// (`GET /api/pages/{id}/attachments`, `pages.ts:384-412`): `None` when
/// the page is missing or trashed; dangling and trashed references are
/// skipped.
pub async fn list_page_attachments(
  worker: &DbWorker,
  page_id: &str,
) -> AttachmentResult<Option<Vec<AiAttachmentSummary>>> {
  let page_id = page_id.to_string();
  repo::run(worker, move |conn| {
    let Some(page) = crate::features::pages::repo::get_page_core(conn, &page_id)? else {
      return Ok(None);
    };
    let ids = attachment_ids_in_content(&page.content);
    let records = repo::get_attachments_by_ids_core(conn, &ids, AttachmentVisibility::Living)?;
    let by_id: HashMap<String, AiAttachmentSummary> = records
      .iter()
      .map(|record| (record.id.clone(), to_ai_attachment_summary(record)))
      .collect();
    let ordered = ids
      .iter()
      .filter_map(|id| by_id.get(id).cloned())
      .collect();
    Ok(Some(ordered))
  })
  .await
}

/// Best-effort search reindex after a trash-state change (Bun
/// `reindexAfterTrashChange`): the transition is already committed, so
/// a failure is swallowed — the worst case is stale search text.
async fn reindex_after_trash_change(worker: &DbWorker, id: &str) {
  let id = id.to_string();
  let _ = repo::run(worker, move |conn| {
    reindex_pages_referencing_attachment_core(conn, &id)?;
    Ok(())
  })
  .await;
}

/// Soft delete (`DELETE /api/attachments/{id}`): the mutation and its
/// operation-log row share one transaction; the search reindex runs
/// after commit. Returns `false` when no living row carries `id`.
pub async fn soft_delete_attachment(worker: &DbWorker, id: &str) -> AttachmentResult<bool> {
  let id = id.to_string();
  let tx_id = id.clone();
  let deleted = repo::run(worker, move |conn| {
    let id = &tx_id;
    repo::with_immediate_tx(conn, |c| {
      if repo::get_attachment_core(c, &id, AttachmentVisibility::Living)?.is_none() {
        return Ok(false);
      }
      if !repo::soft_delete_attachment_core(c, &id)? {
        return Ok(false);
      }
      log_attachment_operation_core(c, OperationKind::AttachmentTrash, &id, LOCAL_CLIENT_ACTOR)?;
      Ok(true)
    })
  })
  .await?;
  if deleted {
    reindex_after_trash_change(worker, id.as_str()).await;
  }
  Ok(deleted)
}

/// Restore (`POST /api/attachments/{id}/restore`): returns the restored
/// living record, or `None` when no trashed row carries `id`.
pub async fn restore_attachment(
  worker: &DbWorker,
  id: &str,
) -> AttachmentResult<Option<AttachmentRecord>> {
  let id = id.to_string();
  let tx_id = id.clone();
  let restored = repo::run(worker, move |conn| {
    let id = &tx_id;
    repo::with_immediate_tx(conn, |c| {
      if repo::get_attachment_core(c, &id, AttachmentVisibility::Trashed)?.is_none() {
        return Ok(false);
      }
      if !repo::restore_attachment_core(c, &id)? {
        return Ok(false);
      }
      log_attachment_operation_core(
        c,
        OperationKind::AttachmentRestore,
        &id,
        LOCAL_CLIENT_ACTOR,
      )?;
      Ok(true)
    })
  })
  .await?;
  if !restored {
    return Ok(None);
  }
  reindex_after_trash_change(worker, id.as_str()).await;
  get_living(worker, id.as_str()).await
}

/// Permanent delete (`DELETE /api/attachments/{id}/permanent`): row and
/// BLOB go in one statement, with the log row in the same transaction.
/// Any visibility may be purged. Returns `false` when no row carries
/// `id`. (The `confirm=permanent` gate is route-level, as in Bun.)
pub async fn permanent_delete_attachment(worker: &DbWorker, id: &str) -> AttachmentResult<bool> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      if repo::get_attachment_core(c, &id, AttachmentVisibility::Any)?.is_none() {
        return Ok(false);
      }
      if !repo::delete_attachment_core(c, &id)? {
        return Ok(false);
      }
      log_attachment_operation_core(
        c,
        OperationKind::AttachmentPermanentDelete,
        &id,
        LOCAL_CLIENT_ACTOR,
      )?;
      Ok(true)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Import provenance reads (no endpoint in Bun; Phase 7 writes)
// ---------------------------------------------------------------------------

/// Reads a provenance snapshot by its own id.
pub async fn get_import_source(
  worker: &DbWorker,
  id: &str,
) -> AttachmentResult<Option<ImportSourceRecord>> {
  let id = id.to_string();
  repo::run(worker, move |conn| repo::get_import_source_core(conn, &id)).await
}

/// Reads the snapshot describing the import that created a page, if any.
pub async fn get_import_source_by_page(
  worker: &DbWorker,
  page_id: &str,
) -> AttachmentResult<Option<ImportSourceRecord>> {
  let page_id = page_id.to_string();
  repo::run(worker, move |conn| repo::get_import_source_by_page_core(conn, &page_id)).await
}

// ---------------------------------------------------------------------------
// Retention (port of `attachment-retention.ts`)
// ---------------------------------------------------------------------------

/// One unreferenced living attachment with its age since upload.
/// `age_since_upload_ms` is `None` when `created_at` cannot be parsed —
/// "unknown age" is never treated as old enough to reclaim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreferencedAttachment {
  pub id: String,
  pub original_name: Option<String>,
  pub byte_size: i64,
  pub created_at: String,
  pub age_since_upload_ms: Option<i64>,
}

/// Outcome of one reclaim pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RetentionResult {
  /// Rows deleted, and their ids.
  pub reclaimed: Vec<String>,
  /// Bytes reclaimed.
  pub bytes: i64,
  /// Unreferenced rows found but too young to touch.
  pub too_young: Vec<UnreferencedAttachment>,
  /// A row that could not be deleted, with the reason.
  pub failed: Vec<FailedReclaim>,
}

/// A row that survived a reclaim because its delete failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedReclaim {
  pub id: String,
  pub reason: String,
}

/// Why a trashed attachment survived a purge pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashedRetentionReason {
  Young,
  PageReference,
  RevisionReference,
}

impl TrashedRetentionReason {
  /// Bun's wire string.
  pub fn as_str(&self) -> &'static str {
    match self {
      TrashedRetentionReason::Young => "young",
      TrashedRetentionReason::PageReference => "page-reference",
      TrashedRetentionReason::RevisionReference => "revision-reference",
    }
  }
}

/// Outcome of one trashed-purge pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrashedPurgeResult {
  /// Rows physically removed, with their BLOBs.
  pub purged: Vec<String>,
  /// Bytes reclaimed by those removals.
  pub bytes: i64,
  /// Rows kept, and the condition that kept them.
  pub retained: Vec<RetainedTrashed>,
}

/// A trashed row kept by the purge, with its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedTrashed {
  pub id: String,
  pub reason: TrashedRetentionReason,
}

/// Parses a stored ISO timestamp to epoch milliseconds (`Date.parse`).
/// Stored values are Bun `toISOString()` output; anything else is
/// unparseable, exactly the rows Bun treats as unknown-aged.
fn parse_epoch_ms(value: &str) -> Option<i64> {
  chrono::DateTime::parse_from_rfc3339(value)
    .ok()
    .map(|parsed| parsed.timestamp_millis())
}

/// Every attachment id referenced by any retained revision snapshot, in
/// one pass (`attachmentIdsInRetainedRevisions`): both `content` and
/// `search_content` are scanned through the shared reader.
fn attachment_ids_in_retained_revisions_core(
  conn: &mut Connection,
) -> AttachmentResult<HashSet<String>> {
  let mut stmt = conn.prepare("SELECT content, search_content FROM page_revisions")?;
  let mapped = stmt.query_map([], |row| {
    Ok((
      row.get::<_, Option<String>>(0)?,
      row.get::<_, Option<String>>(1)?,
    ))
  })?;
  let mut referenced = HashSet::new();
  for row in mapped {
    let (content, search_content) = row?;
    if let Some(content) = &content {
      for id in attachment_ids_in_content(content) {
        referenced.insert(id);
      }
    }
    if let Some(search_content) = &search_content {
      for id in attachment_ids_in_content(search_content) {
        referenced.insert(id);
      }
    }
  }
  Ok(referenced)
}

/// The ids any document still refers to (`referencedIds`): every page
/// row including trashed ones — a binned page can be restored, so its
/// images are still its images — plus retained revision snapshots.
fn referenced_ids_core(conn: &mut Connection) -> AttachmentResult<HashSet<String>> {
  let mut referenced = HashSet::new();
  {
    let mut stmt = conn.prepare("SELECT content FROM pages")?;
    let mapped = stmt.query_map([], |row| row.get::<_, Option<String>>(0))?;
    let mut contents = Vec::new();
    for row in mapped {
      contents.push(row?);
    }
    for content in contents.iter().flatten() {
      if content.is_empty() {
        continue;
      }
      for id in attachment_ids_in_content(content) {
        referenced.insert(id);
      }
    }
  }
  for id in attachment_ids_in_retained_revisions_core(conn)? {
    referenced.insert(id);
  }
  Ok(referenced)
}

/// Every living attachment no document refers to, with its age since
/// upload. Read-only (`findUnreferencedAttachments`).
pub fn find_unreferenced_attachments_core(
  conn: &mut Connection,
  now_ms: i64,
) -> AttachmentResult<Vec<UnreferencedAttachment>> {
  let referenced = referenced_ids_core(conn)?;
  let living = repo::list_attachments_core(conn, AttachmentVisibility::Living)?;
  let mut orphans = Vec::new();
  for attachment in &living {
    if referenced.contains(&attachment.id) {
      continue;
    }
    let age_since_upload_ms =
      parse_epoch_ms(&attachment.created_at).map(|created| (now_ms - created).max(0));
    orphans.push(UnreferencedAttachment {
      id: attachment.id.clone(),
      original_name: attachment.original_name.clone(),
      byte_size: attachment.byte_size,
      created_at: attachment.created_at.clone(),
      age_since_upload_ms,
    });
  }
  Ok(orphans)
}

/// Deletes unreferenced attachments old enough to reclaim
/// (`reclaimUnreferencedAttachments`). Reports rather than throws: a
/// row that vanishes between scan and delete is skipped silently, a
/// failed delete is named. No transaction, as in Bun.
pub fn reclaim_unreferenced_attachments_core(
  conn: &mut Connection,
  min_age_ms: i64,
  now_ms: i64,
) -> AttachmentResult<RetentionResult> {
  let mut result = RetentionResult::default();
  for orphan in find_unreferenced_attachments_core(conn, now_ms)? {
    // An unknown age is never old enough — even at min_age_ms 0.
    if orphan.age_since_upload_ms.is_none_or(|age| age < min_age_ms) {
      result.too_young.push(orphan);
      continue;
    }
    match repo::delete_attachment_core(conn, &orphan.id) {
      Ok(true) => {
        result.bytes += orphan.byte_size;
        result.reclaimed.push(orphan.id);
      }
      Ok(false) => {}
      Err(err) => result.failed.push(FailedReclaim {
        id: orphan.id,
        reason: err.to_string(),
      }),
    }
  }
  Ok(result)
}

/// The ids of retained revision snapshots whose stored content still
/// references the attachment (`revisionIdsReferencingAttachment`): the
/// LIKE prefilter narrows candidates, the shared reader confirms.
fn revision_ids_referencing_attachment_core(
  conn: &mut Connection,
  attachment_id: &str,
) -> AttachmentResult<Vec<String>> {
  let mut stmt = conn.prepare(
    "SELECT id, content, search_content FROM page_revisions
     WHERE (content LIKE '%' || ? || '%' AND content LIKE '%/api/attachments/%')
        OR (search_content LIKE '%' || ? || '%' AND search_content LIKE '%/api/attachments/%')",
  )?;
  let mapped = stmt.query_map(params![attachment_id, attachment_id], |row| {
    Ok((
      row.get::<_, String>(0)?,
      row.get::<_, Option<String>>(1)?,
      row.get::<_, Option<String>>(2)?,
    ))
  })?;
  let mut confirmed = Vec::new();
  for row in mapped {
    let (id, content, search_content) = row?;
    let in_content = content
      .as_deref()
      .is_some_and(|c| attachment_ids_in_content(c).iter().any(|found| found == attachment_id));
    let in_search = search_content
      .as_deref()
      .is_some_and(|c| attachment_ids_in_content(c).iter().any(|found| found == attachment_id));
    if in_content || in_search {
      confirmed.push(id);
    }
  }
  Ok(confirmed)
}

/// Startup purge of soft-deleted attachments
/// (`purgeExpiredTrashedAttachments`). All three conditions must hold,
/// checked in Bun's order: (a) `deleted_at` older than the retention
/// window (unparseable reads as young; exactly at the cutoff is young),
/// (b) no page references the URL (trashed pages included), (c) no
/// retained revision references it. The trashed list is read before
/// the transaction opens, as in Bun; the whole pass is one transaction
/// and each purge logs `attachment.permanent_delete` inside it.
pub fn purge_expired_trashed_attachments_core(
  conn: &mut Connection,
  now_ms: i64,
  retention_days: i64,
) -> AttachmentResult<TrashedPurgeResult> {
  let cutoff = now_ms - retention_days * MS_PER_DAY;
  let trashed = repo::list_attachments_core(conn, AttachmentVisibility::Trashed)?;
  if trashed.is_empty() {
    return Ok(TrashedPurgeResult::default());
  }
  repo::with_immediate_tx(conn, |c| {
    let mut result = TrashedPurgeResult::default();
    for attachment in &trashed {
      let deleted_ms = attachment
        .deleted_at
        .as_deref()
        .and_then(parse_epoch_ms);
      if deleted_ms.is_none_or(|deleted| deleted >= cutoff) {
        result.retained.push(RetainedTrashed {
          id: attachment.id.clone(),
          reason: TrashedRetentionReason::Young,
        });
        continue;
      }
      if !page_ids_referencing_attachment_core(c, &attachment.id)?.is_empty() {
        result.retained.push(RetainedTrashed {
          id: attachment.id.clone(),
          reason: TrashedRetentionReason::PageReference,
        });
        continue;
      }
      if !revision_ids_referencing_attachment_core(c, &attachment.id)?.is_empty() {
        result.retained.push(RetainedTrashed {
          id: attachment.id.clone(),
          reason: TrashedRetentionReason::RevisionReference,
        });
        continue;
      }
      if !repo::delete_attachment_core(c, &attachment.id)? {
        continue;
      }
      log_attachment_operation_core(
        c,
        OperationKind::AttachmentPermanentDelete,
        &attachment.id,
        SYSTEM_ACTOR,
      )?;
      result.bytes += attachment.byte_size;
      result.purged.push(attachment.id.clone());
    }
    Ok(result)
  })
}

/// Every living attachment no document refers to, with its age.
pub async fn find_unreferenced_attachments(
  worker: &DbWorker,
  now_ms: i64,
) -> AttachmentResult<Vec<UnreferencedAttachment>> {
  repo::run(worker, move |conn| find_unreferenced_attachments_core(conn, now_ms)).await
}

/// Deletes unreferenced attachments at least `min_age_ms` old.
pub async fn reclaim_unreferenced_attachments(
  worker: &DbWorker,
  min_age_ms: i64,
  now_ms: i64,
) -> AttachmentResult<RetentionResult> {
  repo::run(worker, move |conn| {
    reclaim_unreferenced_attachments_core(conn, min_age_ms, now_ms)
  })
  .await
}

/// Purges trashed attachments past the retention window that nothing
/// references. The defaults (`DEFAULT_UNREFERENCED_MIN_AGE_MS` for the
/// reclaim, `TRASHED_ATTACHMENT_RETENTION_DAYS` here, both in
/// `models.rs`) are applied at the call site — Phase 8 startup wiring.
pub async fn purge_expired_trashed_attachments(
  worker: &DbWorker,
  now_ms: i64,
  retention_days: i64,
) -> AttachmentResult<TrashedPurgeResult> {
  repo::run(worker, move |conn| {
    purge_expired_trashed_attachments_core(conn, now_ms, retention_days)
  })
  .await
}
