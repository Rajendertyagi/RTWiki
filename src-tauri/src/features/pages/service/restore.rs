use super::*;

/// Input for [`restore_page`] (`RestorePageInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestorePageInput {
  /// When present, use the revision-backed path; otherwise the legacy
  /// fallback.
  pub revision_id: Option<String>,
  pub actor: Option<RecoveryActor>,
  /// Trash restoration only: refuse a living page instead of letting a
  /// stale pre-delete revision undo it. The history UI's
  /// explicit-revision restore deliberately omits this flag so
  /// living-page undo keeps working.
  pub require_trashed: bool,
}

/// Restores ONE trashed page inside the caller's transaction, using
/// the exact steps the single trash restore has always used: resolve
/// the pre-delete snapshot when one is named, validate it whole before
/// any write, capture the current trashed state as a `before_restore`
/// revision so the restore itself is undoable, hand the
/// hierarchy/link/search recovery to `repo::restore_page_core`, and
/// log the operation. A throw (expired or corrupt snapshot) propagates
/// so the caller rolls back. Returns `None` when the page is missing
/// or not trashed. Caller owns the transaction.
pub(super) fn restore_trashed_page_core(
  conn: &mut Connection,
  id: &str,
  actor: RecoveryActor,
  revision_id: Option<&str>,
  restore_identity: bool,
) -> PageResult<Option<Page>> {
  let Some(existing) = repo::get_page_including_trashed(conn, id)? else {
    return Ok(None);
  };
  if existing.deleted_at.is_none() {
    return Ok(None);
  }
  let page_type = existing.page_type;
  let current_content = existing.content.clone();

  let mut revision: Option<RevisionSnapshot> = None;
  let mut children: Option<Vec<ChildSnapshot>> = None;
  let mut links: Option<Vec<String>> = None;
  let search_content: String;
  let current_search: String;

  if let Some(revision_id) = revision_id {
    let found = repo::get_revision_core(conn, revision_id, id)?;
    let Some(found) = found else {
      return Err(PageError::RecoveryDataExpired);
    };
    if is_expired(&found.captured_at) {
      return Err(PageError::RecoveryDataExpired);
    }
    // Validate every required snapshot field BEFORE any mutation. A
    // partial or corrupt snapshot is treated exactly like an expired
    // one: 410, no writes, no half-restored page.
    if found.search_content.is_none()
      || found.children_snapshot.is_none()
      || found.links_snapshot.is_none()
    {
      return Err(PageError::RecoveryDataExpired);
    }
    let parsed_children: Vec<ChildSnapshot> =
      serde_json::from_str(found.children_snapshot.as_deref().expect("checked above"))
        .map_err(|_| PageError::RecoveryDataExpired)?;
    let parsed_links: Vec<String> =
      serde_json::from_str(found.links_snapshot.as_deref().expect("checked above"))
        .map_err(|_| PageError::RecoveryDataExpired)?;
    children = Some(parsed_children);
    links = Some(parsed_links);
    // The snapshot's search text is immutable history and may carry
    // text from an attachment that has since been trashed. Recompute
    // from the restored content under CURRENT attachment visibility;
    // leave the revision row untouched.
    search_content = search_content_for_page_core(conn, &found.page_type, &found.content)?;
    current_search = search_content_for_page_core(conn, &page_type, &current_content)?;
    revision = Some(found);
  } else {
    // Legacy fallback: the restored text IS the current text, so one
    // extraction serves both the restore and the undo capture.
    let current = search_content_for_page_core(conn, &page_type, &current_content)?;
    search_content = current.clone();
    current_search = current;
  }

  // Capture the current trashed state so the restore itself is undoable.
  let before_revision_id = capture_revision_core(
    conn,
    &existing,
    &current_search,
    RevisionCaptureKind::BeforeRestore,
    actor,
    None,
    None,
  )?;

  let page = repo::restore_page_core(
    conn,
    id,
    &RestorePageCoreOptions {
      revision: revision.clone(),
      children,
      links,
      search_content: Some(search_content),
      restore_identity,
      actor,
    },
  )?;
  let Some(page) = page else {
    return Ok(None);
  };
  log_operation_core(
    conn,
    if revision.is_some() {
      OperationKind::PageRevisionRestore
    } else {
      OperationKind::PageRestore
    },
    Some(id),
    Some(&before_revision_id),
    actor,
  )?;
  Ok(Some(page))
}

/// Restores a trashed page from its newest pre-delete snapshot,
/// resolving the snapshot id and restoring it inside ONE DB job and one
/// write transaction.
///
/// The route used to resolve [`latest_pre_delete_revision_id`] in one
/// job and call [`restore_page`] in a second; a prune (or a competing
/// restore) could delete the snapshot in between and turn a restore that
/// would have succeeded into a spurious
/// [`PageError::RecoveryDataExpired`] (410/500). One job removes that
/// window: the worker is single-threaded and the transaction holds the
/// write lock from lookup to commit.
pub async fn restore_page_from_latest_snapshot(
  worker: &DbWorker,
  id: &str,
  actor: Option<RecoveryActor>,
) -> PageResult<Option<Page>> {
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let revision_id = repo::find_latest_pre_delete_revision_core(c, &id)?.map(|r| r.id);
      restore_trashed_page_core(c, &id, resolved_actor, revision_id.as_deref(), false)
    })
  })
  .await
}

/// Restores a page: a trashed page returns to living (revision-backed
/// when a snapshot is named, legacy fallback otherwise); a living page
/// is undone to a named prior revision. `require_trashed` refuses a
/// living page outright. An expired, missing or corrupt snapshot is
/// [`PageError::RecoveryDataExpired`] (410) with no mutation.
pub async fn restore_page(
  worker: &DbWorker,
  id: &str,
  input: &RestorePageInput,
) -> PageResult<Option<Page>> {
  let resolved_actor = resolve_actor(input.actor);
  let id = id.to_string();
  let revision_id = input.revision_id.clone();
  let require_trashed = input.require_trashed;
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_including_trashed(c, &id)? else {
        return Ok(None);
      };
      // A trash restore has no business touching a living page.
      if require_trashed && existing.deleted_at.is_none() {
        return Ok(None);
      }
      let page_type = existing.page_type;
      let current_content = existing.content.clone();

      if existing.deleted_at.is_none() {
        // Living page: the only valid operation is an undo to a prior
        // revision. The legacy fallback is exclusively for pre-015
        // trash, where no snapshot was captured.
        let Some(revision_id) = &revision_id else {
          return Ok(None);
        };
        let Some(revision) = repo::get_revision_core(c, revision_id, &id)? else {
          return Err(PageError::RecoveryDataExpired);
        };
        if is_expired(&revision.captured_at) || revision.search_content.is_none() {
          return Err(PageError::RecoveryDataExpired);
        }
        // Capture the current living state so the undo itself is undoable.
        let current_search = search_content_for_page_core(c, &page_type, &current_content)?;
        let before_revision_id = capture_revision_core(
          c,
          &existing,
          &current_search,
          RevisionCaptureKind::BeforeRestore,
          resolved_actor,
          None,
          None,
        )?;
        // Recompute search text under CURRENT attachment visibility;
        // the revision row itself is never mutated.
        let restored_search =
          search_content_for_page_core(c, &revision.page_type, &revision.content)?;
        let page = repo::restore_living_page_core(
          c,
          &id,
          &RestoreLivingPageCoreOptions {
            // Outgoing links are a derived index of the canonical
            // content: derive them from the revision's own content for
            // rich pages, the same rule updatePage uses. Non-rich page
            // types cannot carry wiki links, so their outgoing set is
            // cleared without parsing the stored blob.
            links: if revision.page_type == PageType::Rich {
              extract_page_links(&revision.content)
            } else {
              Vec::new()
            },
            search_content: restored_search,
            revision,
          },
        )?;
        let Some(page) = page else {
          return Ok(None);
        };
        log_operation_core(
          c,
          OperationKind::PageRevisionRestore,
          Some(&id),
          Some(&before_revision_id),
          resolved_actor,
        )?;
        Ok(Some(page))
      } else {
        // Trashed page. A normal trash restore (requireTrashed) keeps
        // the row's identity; an explicit undo to a named revision
        // overwrites it with the snapshot's values, NULL included.
        restore_trashed_page_core(
          c,
          &id,
          resolved_actor,
          revision_id.as_deref(),
          !require_trashed,
        )
      }
    })
  })
  .await
}

/// Stored `parent_id`/`deleted_at` for the batch-restore depth walk
/// (trashed rows included, exactly as Bun reads them).
pub(super) fn stored_parent_and_deleted(
  conn: &mut Connection,
  id: &str,
) -> PageResult<Option<(Option<String>, Option<String>)>> {
  // Fixed SQL, called once per ancestor inside the batch-restore depth
  // walk: keep it in the prepared-statement cache, scoped so the borrow
  // ends before the caller touches the connection again.
  let row = {
    let mut stmt = conn.prepare_cached("SELECT parent_id, deleted_at FROM pages WHERE id = ?")?;
    stmt
      .query_row(params![id], |row| {
        Ok((
          row.get::<_, Option<String>>(0)?,
          row.get::<_, Option<String>>(1)?,
        ))
      })
      .optional()?
  };
  Ok(row.map(|(parent, deleted)| (parent.filter(|s| !s.is_empty()), deleted)))
}

/// Restores several trashed pages in ONE write transaction, reusing
/// the exact per-page core the single trash restore uses. The batch
/// resolves the newest pre-delete snapshot per page inside the
/// transaction. A throw (expired/corrupt snapshot) rolls the whole
/// batch back — all-or-nothing.
///
/// Normalization happens before anything is restored: ids are deduped
/// and unknown or not-trashed ids are dropped (an all-unknown batch
/// returns an empty list). Survivors are restored SHALLOWEST-FIRST
/// (depth = ancestor count over the stored `parent_id` chain, trashed
/// rows included, computed before any restore; ties keep input order),
/// the opposite of batch-delete's deepest-first, so a restored parent
/// is living again before its restored children land under it.
/// Returns the ids actually restored, in shallowest-first order.
pub async fn restore_pages(
  worker: &DbWorker,
  ids: &[String],
  actor: Option<RecoveryActor>,
) -> PageResult<Vec<String>> {
  let resolved_actor = resolve_actor(actor);
  let ids = ids.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      // Dedupe, preserving first-seen input order.
      let mut requested: Vec<String> = Vec::new();
      let mut seen: HashSet<String> = HashSet::new();
      for id in &ids {
        if seen.insert(id.clone()) {
          requested.push(id.clone());
        }
      }
      // Trashed pages only, with depth computed BEFORE anything is
      // restored (a restore rewrites parent_id/position). The walk
      // reads stored parent_id rows directly — trashed ancestors
      // included — and the visited set bounds it if the stored
      // hierarchy were ever cyclic.
      let mut candidates: Vec<(String, usize, usize)> = Vec::new();
      for (index, id) in requested.iter().enumerate() {
        let Some((parent_id, deleted_at)) = stored_parent_and_deleted(c, id)? else {
          continue;
        };
        if deleted_at.is_none() {
          continue;
        }
        let mut depth = 0usize;
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(id.clone());
        let mut cursor = parent_id;
        while let Some(parent) = cursor {
          if visited.contains(&parent) {
            break;
          }
          visited.insert(parent.clone());
          depth += 1;
          cursor = stored_parent_and_deleted(c, &parent)?.and_then(|(p, _)| p);
        }
        candidates.push((id.clone(), index, depth));
      }
      candidates.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)));

      let mut restored_ids: Vec<String> = Vec::new();
      for (id, _, _) in &candidates {
        let revision_id = repo::find_latest_pre_delete_revision_core(c, id)?.map(|r| r.id);
        let page = restore_trashed_page_core(c, id, resolved_actor, revision_id.as_deref(), false)?;
        if page.is_some() {
          restored_ids.push(id.clone());
        }
      }
      Ok(restored_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Permanent delete, revision history, retention prune
// ---------------------------------------------------------------------------
