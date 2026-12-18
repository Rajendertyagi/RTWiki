//! Trash operations (soft delete, restore, permanent delete) and import
//! provenance reads.

use super::common::{log_attachment_operation_core, LOCAL_CLIENT_ACTOR};
use super::reads::{get_living, reindex_after_trash_change};
use crate::core::db::DbWorker;
use crate::features::attachments::models::{
  AttachmentRecord, AttachmentResult, ImportSourceRecord,
};
use crate::features::attachments::repo;
use crate::features::pages::models::OperationKind;

/// Soft delete (`DELETE /api/attachments/{id}`): the mutation and its
/// operation-log row share one transaction; the search reindex runs
/// after commit. Returns `false` when no living row carries `id`.
pub async fn soft_delete_attachment(worker: &DbWorker, id: &str) -> AttachmentResult<bool> {
  let id = id.to_string();
  let tx_id = id.clone();
  let deleted = repo::run(worker, move |conn| {
    let id = &tx_id;
    repo::with_immediate_tx(conn, |c| {
      // The UPDATE itself filters `deleted_at IS NULL` and reports the
      // change count, so it is the existence check: a pre-read would only
      // add a second statement and load text nobody reads.
      if !repo::soft_delete_attachment_core(c, id)? {
        return Ok(false);
      }
      log_attachment_operation_core(c, OperationKind::AttachmentTrash, id, LOCAL_CLIENT_ACTOR)?;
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
      // Same as soft delete: the UPDATE's `deleted_at IS NOT NULL`
      // predicate and change count are the existence check, and the
      // response record is read after the mutation.
      if !repo::restore_attachment_core(c, id)? {
        return Ok(false);
      }
      log_attachment_operation_core(c, OperationKind::AttachmentRestore, id, LOCAL_CLIENT_ACTOR)?;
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
      // The DELETE's change count is the existence check; no pre-read.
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
  repo::run(worker, move |conn| {
    repo::get_import_source_by_page_core(conn, &page_id)
  })
  .await
}
