use super::*;

const SELECT_REVISION_BY_ID_SQL: &str = concat!(
  "SELECT ",
  revision_columns!(),
  " FROM page_revisions WHERE id = ? AND page_id = ?"
);

const LIST_REVISIONS_SQL: &str = concat!(
  "SELECT ",
  revision_columns!(),
  " FROM page_revisions WHERE page_id = ? ORDER BY captured_at DESC, rowid DESC LIMIT ?"
);

const FIND_LATEST_PRE_DELETE_REVISION_SQL: &str = concat!(
  "SELECT ",
  revision_columns!(),
  " FROM page_revisions\n\
     WHERE page_id = ?\n\
       AND capture_kind = 'before_soft_delete'\n\
       AND captured_at >= ?\n\
       AND search_content IS NOT NULL\n\
       AND children_snapshot IS NOT NULL\n\
       AND links_snapshot IS NOT NULL\n\
     ORDER BY captured_at DESC, rowid DESC\n\
     LIMIT 1"
);

const LIST_OPERATIONS_SQL: &str = concat!(
  "SELECT ",
  operation_columns!(),
  " FROM operation_log ORDER BY created_at DESC, rowid DESC LIMIT ?"
);

/// Inserts one revision snapshot. Caller must hold the write lock.
pub fn insert_revision_core(conn: &mut Connection, revision: &RevisionSnapshot) -> PageResult<()> {
  ensure_safe_js_int(revision.version, 1, "version")?;
  ensure_safe_js_int(revision.position, 0, "position")?;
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
  let mut stmt = conn.prepare_cached(SELECT_REVISION_BY_ID_SQL)?;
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
  let mut stmt = conn.prepare_cached(LIST_REVISIONS_SQL)?;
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
  async move {
    run(worker, move |conn| {
      list_revisions_core(conn, &page_id, limit)
    })
    .await
  }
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
  let mut stmt = conn.prepare_cached(FIND_LATEST_PRE_DELETE_REVISION_SQL)?;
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
  let mut stmt = conn.prepare_cached(LIST_OPERATIONS_SQL)?;
  let mut rows = stmt.query(params![limit])?;
  let mut out = Vec::new();
  while let Some(row) = rows.next()? {
    out.push(operation_row_to_record(row)?);
  }
  Ok(out)
}

/// Newest-first, bounded recent operations.
pub async fn list_operations(worker: &DbWorker, limit: i64) -> PageResult<Vec<OperationRecord>> {
  run(worker, move |conn| list_operations_core(conn, limit)).await
}
