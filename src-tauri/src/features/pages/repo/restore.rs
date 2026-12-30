use super::*;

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
      write_sibling_order(
        conn,
        target_parent_id.as_deref(),
        &page_order,
        Some(&restore),
      )?;
    } else {
      write_sibling_order(
        conn,
        promoted_parent_id.as_deref(),
        &promoted_siblings,
        None,
      )?;
      let siblings: Vec<String> = list_child_refs_core(conn, target_parent_id.as_deref())?
        .into_iter()
        .map(|s| s.id)
        .collect();
      let insert_at = (revision.position.max(0) as usize).min(siblings.len());
      let mut page_order: Vec<String> = Vec::with_capacity(siblings.len() + 1);
      page_order.extend_from_slice(&siblings[..insert_at]);
      page_order.push(id.to_string());
      page_order.extend_from_slice(&siblings[insert_at..]);
      write_sibling_order(
        conn,
        target_parent_id.as_deref(),
        &page_order,
        Some(&restore),
      )?;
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
  let existing_row: Option<(Option<String>, Option<String>, Option<i64>)> = conn
    .query_row(
      "SELECT parent_id, deleted_at, version FROM pages WHERE id = ?",
      params![id],
      |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()?;
  let Some((origin_parent_id, deleted_at, current_version)) = existing_row else {
    return Ok(None);
  };
  if deleted_at.is_some() {
    return Ok(None);
  }
  let next_version = checked_next_version(current_version.unwrap_or(0))?;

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
    let origin_siblings: Vec<String> = list_child_refs_core(conn, origin_parent_id.as_deref())?
      .into_iter()
      .map(|s| s.id)
      .filter(|sibling_id| sibling_id != id)
      .collect();
    write_sibling_order(conn, origin_parent_id.as_deref(), &origin_siblings, None)?;
  }

  let preview_text = crate::features::pages::preview::extract_page_preview_text(
    revision.page_type,
    &revision.content,
  );
  conn.execute(
    "UPDATE pages
     SET title = ?, content = ?, preview_text = ?, page_type = ?, icon = ?, color = ?,
         is_template = ?, is_snippet = ?,
         created_at = ?, updated_at = ?, version = ?
     WHERE id = ?",
    params![
      revision.title,
      revision.content,
      preview_text,
      revision.page_type.as_str(),
      revision.icon.map(|i| i.as_str()),
      revision.color.map(|c| c.as_str()),
      if revision.is_template { 1 } else { 0 },
      if revision.is_snippet { 1 } else { 0 },
      revision.created_at,
      now,
      next_version,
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
