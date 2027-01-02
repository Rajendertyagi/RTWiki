use super::*;

/// Duplicates a living page. The pre-read and search computation are
/// bare (no transaction), exactly as Bun; the repository copies
/// outgoing links inside the duplicate's own transaction, so a
/// link-copy failure rolls the copy back entirely.
pub async fn duplicate_page(worker: &DbWorker, id: &str) -> PageResult<Option<Page>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(source) = repo::get_page_core(conn, &id)? else {
      return Ok(None);
    };
    let search_content = search_content_for_page_core(conn, &source.page_type, &source.content)?;
    repo::duplicate_page_core(conn, &id, Some(&search_content))
  })
  .await
}

// ---------------------------------------------------------------------------
// Hierarchy moves (single + batch)
// ---------------------------------------------------------------------------

/// Transactional hierarchy move (delegates to the repository core,
/// which owns the transaction and all hierarchy validation).
pub async fn move_page(
  worker: &DbWorker,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> PageResult<MovePageResult> {
  if !(0..=MAX_SAFE_JS_INT).contains(&new_position) {
    return Err(PageError::Validation(format!(
      "newPosition must be between 0 and {MAX_SAFE_JS_INT}"
    )));
  }
  repo::move_page(worker, page_id, new_parent_id, new_position).await
}

/// Moves several pages in ONE write transaction, reusing the exact
/// per-page core the single move uses, so a batch can never diverge
/// from single-page behaviour. Normalization happens before anything
/// moves: duplicate ids keep their first move, and any move whose page
/// is a descendant of another moved page is dropped (the ancestor move
/// wins — the descendant rides along inside the subtree). Survivors
/// are applied in input order; each core validates against the state
/// left by the previous moves, so a combination that would create a
/// cycle throws and the single transaction rolls the whole batch back
/// — all-or-nothing. Returns the ids actually moved, in input order.
pub async fn move_pages(
  worker: &DbWorker,
  moves: &[BatchMovePageInput],
) -> PageResult<Vec<String>> {
  move_pages_with_options(worker, moves, true).await
}

/// Transactional batch move with configurable descendant handling:
/// - `preserve_subtrees = true`: drops any move whose living ancestor is also
///   moving so drag-and-drop and cut/paste carry entire subtrees intact.
/// - `preserve_subtrees = false`: applies every deduplicated move in exact
///   input order inside one SQLite write transaction (keyboard indent/outdent).
///
/// Any unknown page, invalid parent, or cycle rolls the entire transaction back.
pub async fn move_pages_with_options(
  worker: &DbWorker,
  moves: &[BatchMovePageInput],
  preserve_subtrees: bool,
) -> PageResult<Vec<String>> {
  for mv in moves {
    mv.validate()?;
  }
  let moves = moves.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      // Dedupe by page id, preserving first-seen input order.
      let mut requested: Vec<BatchMovePageInput> = Vec::new();
      let mut seen: HashSet<String> = HashSet::new();
      for mv in &moves {
        if seen.insert(mv.id.clone()) {
          requested.push(mv.clone());
        }
      }
      let requested_ids: HashSet<&str> = requested.iter().map(|m| m.id.as_str()).collect();

      let mut survivors: Vec<BatchMovePageInput> = Vec::new();
      for mv in &requested {
        // An unknown (or trashed) page is a 404, never a silent skip.
        if repo::get_page_core(c, &mv.id)?.is_none() {
          return Err(PageError::Hierarchy {
            message: "Page not found".to_string(),
            status: 404,
          });
        }
        if !preserve_subtrees {
          survivors.push(mv.clone());
          continue;
        }
        // Drop any move whose living ancestor chain reaches another
        // requested page. Membership is checked against the original
        // requested set, so a grandchild is dropped even when its
        // intermediate parent is also dropped. The visited set bounds
        // the walk if the stored hierarchy were ever cyclic.
        let mut dropped = false;
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(mv.id.clone());
        let mut cursor = repo::get_parent_id_core(c, &mv.id)?;
        while let Some(Some(parent_id)) = cursor {
          if requested_ids.contains(parent_id.as_str()) {
            dropped = true;
            break;
          }
          if visited.contains(&parent_id) {
            break;
          }
          visited.insert(parent_id.clone());
          cursor = repo::get_parent_id_core(c, &parent_id)?;
        }
        if !dropped {
          survivors.push(mv.clone());
        }
      }

      let mut moved_ids: Vec<String> = Vec::new();
      for mv in &survivors {
        repo::move_page_core(c, &mv.id, mv.new_parent_id.as_deref(), mv.new_position)?;
        moved_ids.push(mv.id.clone());
      }
      Ok(moved_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Soft delete (single + batch, deepest-first)
// ---------------------------------------------------------------------------

/// Moves one living page to Trash: pre-delete revision, child
/// promotion, search-row and outgoing-link removal, and the
/// `page.trash` operation row, in one transaction. Returns false when
/// no living page exists.
pub async fn soft_delete_page(
  worker: &DbWorker,
  id: &str,
  actor: Option<RecoveryActor>,
) -> PageResult<bool> {
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_core(c, &id)? else {
        return Ok(false);
      };
      let search_content = search_content_for_page_core(c, &existing.page_type, &existing.content)?;
      let Some(revision_id) = repo::soft_delete_page_core(c, &id, &search_content, resolved_actor)?
      else {
        return Ok(false);
      };
      log_operation_core(
        c,
        OperationKind::PageTrash,
        Some(&id),
        Some(&revision_id),
        resolved_actor,
      )?;
      Ok(true)
    })
  })
  .await
}

/// Ancestor count over the living parent chain (Bun `depthOf` in
/// `softDeletePages`): the visited set bounds the walk if the stored
/// hierarchy were ever cyclic.
pub(super) fn living_depth(conn: &mut Connection, id: &str) -> PageResult<usize> {
  let mut depth = 0usize;
  let mut visited: HashSet<String> = HashSet::new();
  visited.insert(id.to_string());
  let mut cursor = repo::get_parent_id_core(conn, id)?;
  while let Some(Some(parent_id)) = cursor {
    if visited.contains(&parent_id) {
      break;
    }
    visited.insert(parent_id.clone());
    depth += 1;
    cursor = repo::get_parent_id_core(conn, &parent_id)?;
  }
  Ok(depth)
}

/// Moves several pages to Trash in ONE write transaction, reusing the
/// exact per-page core the single soft delete uses. Normalization
/// happens before anything is deleted: ids are deduped and unknown or
/// already-trashed ids are dropped, but an explicitly requested living
/// descendant is NEVER dropped just because an ancestor is also in the
/// batch (ADR-059). Survivors are trashed DEEPEST-FIRST (depth =
/// ancestor count, computed before any deletion; ties keep input
/// order). Returns the ids actually trashed, in deepest-first order;
/// an all-unknown batch returns an empty list rather than failing.
pub async fn soft_delete_pages(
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
      // Living pages only: `get_page_core` already excludes trashed
      // rows, so an unknown or already-trashed id never enters the set.
      let mut living: HashSet<String> = HashSet::new();
      for id in &requested {
        if repo::get_page_core(c, id)?.is_some() {
          living.insert(id.clone());
        }
      }
      let mut survivors: Vec<(String, usize, usize)> = Vec::new();
      for (index, id) in requested.iter().enumerate() {
        if living.contains(id) {
          survivors.push((id.clone(), index, living_depth(c, id)?));
        }
      }
      survivors.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));

      let mut trashed_ids: Vec<String> = Vec::new();
      for (id, _, _) in &survivors {
        let Some(existing) = repo::get_page_core(c, id)? else {
          continue;
        };
        let search_content =
          search_content_for_page_core(c, &existing.page_type, &existing.content)?;
        let Some(revision_id) =
          repo::soft_delete_page_core(c, id, &search_content, resolved_actor)?
        else {
          continue;
        };
        log_operation_core(
          c,
          OperationKind::PageTrash,
          Some(id),
          Some(&revision_id),
          resolved_actor,
        )?;
        trashed_ids.push(id.clone());
      }
      Ok(trashed_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Backlinks and list merges
// ---------------------------------------------------------------------------
