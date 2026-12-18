//! Retention (port of `attachment-retention.ts`): unreferenced reclaim and
//! expired-trashed purge, cores plus async wrappers.

use super::common::{log_attachment_operation_core, SYSTEM_ACTOR};
use crate::core::db::DbWorker;
use crate::features::attachments::models::{AttachmentResult, AttachmentVisibility, MS_PER_DAY};
use crate::features::attachments::repo;
use crate::features::pages::models::OperationKind;
use crate::features::pages::service::{
  attachment_ids_in_content, page_ids_referencing_attachment_core,
};
use rusqlite::{params, Connection};
use std::collections::HashSet;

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
    // Stream one page body at a time: startup reclaim must never hold every
    // page's full content at once.
    let mut stmt = conn.prepare("SELECT content FROM pages")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
      let Some(content) = row.get::<_, Option<String>>(0)? else {
        continue;
      };
      if content.is_empty() {
        continue;
      }
      for id in attachment_ids_in_content(&content) {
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
    if orphan
      .age_since_upload_ms
      .is_none_or(|age| age < min_age_ms)
    {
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
    let in_content = content.as_deref().is_some_and(|c| {
      attachment_ids_in_content(c)
        .iter()
        .any(|found| found == attachment_id)
    });
    let in_search = search_content.as_deref().is_some_and(|c| {
      attachment_ids_in_content(c)
        .iter()
        .any(|found| found == attachment_id)
    });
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
      let deleted_ms = attachment.deleted_at.as_deref().and_then(parse_epoch_ms);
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
  repo::run(worker, move |conn| {
    find_unreferenced_attachments_core(conn, now_ms)
  })
  .await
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn referenced_ids_streams_every_page() {
    let mut conn = Connection::open_in_memory().expect("open in-memory database");
    conn
      .execute_batch(
        "CREATE TABLE pages (content TEXT);
         CREATE TABLE page_revisions (content TEXT, search_content TEXT);",
      )
      .expect("schema");
    let page_count = 2000usize;
    {
      let mut insert = conn
        .prepare("INSERT INTO pages (content) VALUES (?)")
        .expect("prepare page insert");
      for index in 0..page_count {
        insert
          .execute([format!("/api/attachments/att-{index}")])
          .expect("insert page");
      }
      insert
        .execute([Option::<String>::None])
        .expect("null content");
      insert.execute([String::new()]).expect("empty content");
    }
    conn
      .execute(
        "INSERT INTO page_revisions (content, search_content) VALUES (?, ?)",
        params!["/api/attachments/rev-att", "/api/attachments/search-att"],
      )
      .expect("insert revision");

    let referenced = referenced_ids_core(&mut conn).expect("scan");
    assert_eq!(referenced.len(), page_count + 2);
    assert!(referenced.contains("att-0"));
    assert!(referenced.contains(&format!("att-{}", page_count - 1)));
    assert!(referenced.contains("rev-att"));
    assert!(referenced.contains("search-att"));
  }
}
