use super::*;

/// Stored `structure_version` for a page (any state), or 0 when missing.
pub fn get_structure_version_core(conn: &mut Connection, id: &str) -> PageResult<i64> {
  let mut stmt = conn.prepare_cached("SELECT structure_version FROM pages WHERE id = ?")?;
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
