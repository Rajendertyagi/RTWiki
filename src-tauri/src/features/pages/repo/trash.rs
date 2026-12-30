use super::*;

const LIST_TRASHED_PAGES_SQL: &str = concat!(
  "SELECT ",
  page_summary_columns!(),
  " FROM pages WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC"
);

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
      children_snapshot: Some(serde_json::to_string(&children_snapshot).map_err(|e| {
        PageError::Validation(format!("children snapshot serialisation failed: {e}"))
      })?),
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
  let mut stmt = conn.prepare_cached(LIST_TRASHED_PAGES_SQL)?;
  let mut rows = stmt.query([])?;
  let mut pages = Vec::new();
  while let Some(row) = rows.next()? {
    pages.push(row_to_page_summary(row, None)?);
  }
  let total = ensure_safe_js_int(pages.len() as i64, 0, "total")?;
  Ok(PageListResult { pages, total })
}

/// All soft-deleted pages, newest-deleted first.
pub async fn list_trashed_pages(worker: &DbWorker) -> PageResult<PageListResult> {
  run(worker, list_trashed_pages_core).await
}
