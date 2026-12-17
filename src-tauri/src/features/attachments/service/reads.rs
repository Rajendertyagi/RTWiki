//! Read composition over the repository cores: lists, metadata and the
//! download/view pair, plus the post-trash reindex.

use crate::features::attachments::models::{
  to_ai_attachment_summary, AiAttachmentSummary, AttachmentRecord, AttachmentResult,
  AttachmentVisibility,
};
use crate::features::attachments::repo::{self, AttachmentBytes};
use crate::core::db::DbWorker;
use crate::features::pages::service::{
  attachment_ids_in_content, reindex_pages_referencing_attachment_core,
};
use std::collections::HashMap;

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
pub(super) async fn reindex_after_trash_change(worker: &DbWorker, id: &str) {
  let id = id.to_string();
  let _ = repo::run(worker, move |conn| {
    reindex_pages_referencing_attachment_core(conn, &id)?;
    Ok(())
  })
  .await;
}
