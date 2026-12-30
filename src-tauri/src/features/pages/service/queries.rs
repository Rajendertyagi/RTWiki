use super::*;

/// One backlink/outgoing-link entry with its snippet (`BacklinkEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklinkEntry {
  pub id: String,
  pub title: String,
  pub snippet: Option<String>,
}

/// Living pages whose Rich Note content links to `target_id`, each with
/// a short snippet of the surrounding inline text.
pub async fn list_backlinks(worker: &DbWorker, target_id: &str) -> PageResult<Vec<BacklinkEntry>> {
  let target_id = target_id.to_string();
  repo::run(worker, move |conn| {
    let rows = repo::list_backlinks_core(conn, &target_id)?;
    let mut out = Vec::with_capacity(rows.len());
    for (row, content) in rows {
      out.push(BacklinkEntry {
        id: row.id,
        title: row.title,
        snippet: find_link_context(&content, &target_id),
      });
    }
    Ok(out)
  })
  .await
}

/// Living pages this page links to (outgoing relationships). Snippets
/// are always `None` (Bun parity).
pub async fn list_outgoing_links(
  worker: &DbWorker,
  source_id: &str,
) -> PageResult<Vec<BacklinkEntry>> {
  let source_id = source_id.to_string();
  repo::run(worker, move |conn| {
    let rows = repo::list_outgoing_links_core(conn, &source_id)?;
    Ok(
      rows
        .into_iter()
        .map(|row| BacklinkEntry {
          id: row.id,
          title: row.title,
          snippet: None,
        })
        .collect(),
    )
  })
  .await
}

/// Lists living pages with backlink counts merged onto each DTO: ONE
/// aggregate query over this list window's ids (both repository
/// branches flow through here, so neither can drift). Never per-row.
pub async fn list_pages(
  worker: &DbWorker,
  options: &ListPagesOptions,
) -> PageResult<PageListResult> {
  if !(1..=MAX_SAFE_JS_INT).contains(&options.limit) {
    return Err(PageError::Validation(format!(
      "limit must be between 1 and {MAX_SAFE_JS_INT}"
    )));
  }
  if !(0..=MAX_SAFE_JS_INT).contains(&options.offset) {
    return Err(PageError::Validation(format!(
      "offset must be between 0 and {MAX_SAFE_JS_INT}"
    )));
  }
  let options = options.clone();
  repo::run(worker, move |conn| {
    let mut result = repo::list_pages_core(conn, &options)?;
    let ids: Vec<String> = result.pages.iter().map(|p| p.id.clone()).collect();
    let counts = repo::count_backlinks_by_target_core(conn, &ids)?;
    for page in &mut result.pages {
      let count = super::models::ensure_safe_js_int(
        counts.get(&page.id).copied().unwrap_or(0),
        0,
        "backlinkCount",
      )?;
      page.backlink_count = Some(count);
    }
    Ok(result)
  })
  .await
}

/// Complete living page tree snapshot in one `DbWorker` read transaction with
/// deterministic `(parent_id, position, id)` ordering and snapshot-consistent
/// `backlinkCount`. Strictly never selects `content`.
pub async fn list_tree_pages(worker: &DbWorker) -> PageResult<PageListResult> {
  repo::list_tree_pages(worker).await
}

/// All soft-deleted pages, newest-deleted first.
pub async fn list_trashed_pages(worker: &DbWorker) -> PageResult<PageListResult> {
  repo::list_trashed_pages(worker).await
}

// ---------------------------------------------------------------------------
// Restore (single, living-page undo, batch shallowest-first)
// ---------------------------------------------------------------------------

/// Permanently deletes a soft-deleted page: revision history and
/// operations for the page are purged, one metadata-only
/// `page.permanent_delete` event is recorded, then the search row and
/// page row go. One transaction. Returns false when the page is
/// missing or still living.
pub async fn permanently_delete_page(
  worker: &DbWorker,
  id: &str,
  actor: Option<RecoveryActor>,
) -> PageResult<bool> {
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      repo::permanently_delete_page_core(c, &id, resolved_actor)
    })
  })
  .await
}

/// Bounded newest-first revision history for one page. The limit
/// defaults to [`MAX_PAGE_REVISIONS_PER_PAGE`], as in Bun.
pub async fn list_page_revisions(
  worker: &DbWorker,
  id: &str,
  limit: Option<i64>,
) -> PageResult<Vec<RevisionSnapshot>> {
  let limit = limit.unwrap_or(MAX_PAGE_REVISIONS_PER_PAGE);
  if !(1..=MAX_SAFE_JS_INT).contains(&limit) {
    return Err(PageError::Validation(format!(
      "limit must be between 1 and {MAX_SAFE_JS_INT}"
    )));
  }
  repo::list_revisions(worker, id, limit).await
}

/// Id of the newest usable pre-delete snapshot, when one exists. The
/// normal trash-restore route uses it so hierarchy, links and search
/// text come back; pages trashed before migration 015 have no snapshot
/// and fall back to legacy.
pub async fn latest_pre_delete_revision_id(
  worker: &DbWorker,
  id: &str,
) -> PageResult<Option<String>> {
  Ok(
    repo::find_latest_pre_delete_revision(worker, id)
      .await?
      .map(|r| r.id),
  )
}

/// Bounded newest-first recent operations for the recovery view.
pub async fn list_recovery_operations(
  worker: &DbWorker,
  limit: i64,
) -> PageResult<Vec<OperationRecord>> {
  if !(1..=MAX_SAFE_JS_INT).contains(&limit) {
    return Err(PageError::Validation(format!(
      "limit must be between 1 and {MAX_SAFE_JS_INT}"
    )));
  }
  repo::list_operations(worker, limit).await
}

/// One transactional retention pass; call once at startup. The cutoff
/// (`now - RECOVERY_RETENTION_DAYS`) is computed here, exactly as Bun
/// computes it in the service before delegating to the repository.
pub async fn prune_recovery_data(worker: &DbWorker) -> PageResult<PruneResult> {
  let cutoff = (chrono::Utc::now() - chrono::Duration::days(RECOVERY_RETENTION_DAYS))
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  repo::prune_recovery_data(worker, &cutoff, MAX_PAGE_REVISIONS_PER_PAGE).await
}

// ---------------------------------------------------------------------------
// Targeted diagram edit (route composition, service-owned)
// ---------------------------------------------------------------------------
