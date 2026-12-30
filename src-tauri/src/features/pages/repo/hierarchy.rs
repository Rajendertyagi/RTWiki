use super::*;

/// Living parent id of a page: outer `None` = missing/trashed,
/// `Some(None)` = root, `Some(Some(id))` = parent. (Bun returns
/// `string | null | undefined` with the same three states; empty-string
/// parents read as root via Bun's `|| null`.)
pub fn get_parent_id_core(
  conn: &mut Connection,
  page_id: &str,
) -> PageResult<Option<Option<String>>> {
  let mut stmt =
    conn.prepare_cached("SELECT parent_id FROM pages WHERE id = ? AND deleted_at IS NULL")?;
  let row = stmt
    .query_row(params![page_id], |row| row.get::<_, Option<String>>(0))
    .optional()?;
  Ok(row.map(|parent| parent.filter(|s| !s.is_empty())))
}

/// Living parent id of a page (see core).
pub fn get_parent_id<'a>(
  worker: &'a DbWorker,
  page_id: &str,
) -> impl std::future::Future<Output = PageResult<Option<Option<String>>>> + Send + 'a {
  let page_id = page_id.to_string();
  async move { run(worker, move |conn| get_parent_id_core(conn, &page_id)).await }
}

/// Living children of a parent (`None` = roots), ordered by position
/// then rowid. The `rowid` tie-break (copied verbatim, with Bun's
/// caveat) is not preserved by `VACUUM INTO`; every writer of
/// `position` sits inside `BEGIN IMMEDIATE`, so ties do not occur in
/// practice. See docs/BACKUP_PLAN.md 3.3.
pub fn list_child_refs_core(
  conn: &mut Connection,
  parent_id: Option<&str>,
) -> PageResult<Vec<SiblingRef>> {
  let mut out = Vec::new();
  match parent_id {
    None => {
      let mut stmt = conn.prepare_cached(
        "SELECT id, position FROM pages WHERE parent_id IS NULL AND deleted_at IS NULL ORDER BY position, rowid",
      )?;
      let mapped = stmt.query_map([], |row| {
        Ok(SiblingRef {
          id: row.get(0)?,
          position: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
        })
      })?;
      for row in mapped {
        let sibling = row?;
        ensure_safe_js_int(sibling.position, 0, "position")?;
        out.push(sibling);
      }
    }
    Some(parent) => {
      let mut stmt = conn.prepare_cached(
        "SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position, rowid",
      )?;
      let mapped = stmt.query_map(params![parent], |row| {
        Ok(SiblingRef {
          id: row.get(0)?,
          position: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
        })
      })?;
      for row in mapped {
        let sibling = row?;
        ensure_safe_js_int(sibling.position, 0, "position")?;
        out.push(sibling);
      }
    }
  }
  Ok(out)
}

/// Living children of a parent, ordered by position then rowid.
pub fn list_child_refs<'a>(
  worker: &'a DbWorker,
  parent_id: Option<&str>,
) -> impl std::future::Future<Output = PageResult<Vec<SiblingRef>>> + Send + 'a {
  let parent_id = parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      list_child_refs_core(conn, parent_id.as_deref())
    })
    .await
  }
}

/// Rewrites sibling positions to contiguous 0..n-1. A row whose
/// position actually changes also increments `structure_version`.
/// `skip_id` is placed without the bump (its parent change already
/// bumped it in the same transaction) — but still written, exactly
/// as Bun writes it unconditionally.
fn reindex_siblings(
  conn: &mut Connection,
  siblings: &[SiblingRef],
  skip_id: Option<&str>,
) -> PageResult<()> {
  for (index, sibling) in siblings.iter().enumerate() {
    let next_pos = ensure_safe_js_int(index as i64, 0, "position")?;
    if Some(sibling.id.as_str()) == skip_id {
      conn.execute(
        "UPDATE pages SET position = ? WHERE id = ?",
        params![next_pos, sibling.id],
      )?;
      continue;
    }
    let current: Option<Option<i64>> = conn
      .query_row(
        "SELECT position FROM pages WHERE id = ?",
        params![sibling.id],
        |row| row.get(0),
      )
      .optional()?;
    let Some(Some(position)) = current else {
      continue;
    };
    if position == index as i64 {
      continue;
    }
    conn.execute(
      "UPDATE pages SET position = ?, structure_version = structure_version + 1 WHERE id = ?",
      params![next_pos, sibling.id],
    )?;
  }
  Ok(())
}

/// Extra columns for the page re-entering the tree on restore.
pub(super) struct RestoreOverride {
  pub(super) id: String,
  pub(super) created_at: String,
  pub(super) updated_at: String,
}

/// Writes an exact sibling order at `parent_id`, making room and
/// compacting in one pass. Every row whose parent or position changes
/// gets one `structure_version` increment. `restore` supplies the
/// re-entering page's original `created_at` (never the restore time),
/// clears `deleted_at` and bumps `version`.
pub(super) fn write_sibling_order(
  conn: &mut Connection,
  parent_id: Option<&str>,
  ordered_ids: &[String],
  restore: Option<&RestoreOverride>,
) -> PageResult<()> {
  for (index, id) in ordered_ids.iter().enumerate() {
    let next_pos = ensure_safe_js_int(index as i64, 0, "position")?;
    let row: Option<(Option<String>, Option<i64>, Option<i64>)> = conn
      .query_row(
        "SELECT parent_id, position, version FROM pages WHERE id = ?",
        params![id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
      )
      .optional()?;
    let Some((row_parent, row_position, row_version)) = row else {
      continue;
    };
    let is_restored = restore.map(|r| r.id == *id).unwrap_or(false);
    let parent_changed = row_parent.as_deref() != parent_id;
    let position_changed = row_position.unwrap_or(0) != index as i64;
    if !is_restored && !parent_changed && !position_changed {
      continue;
    }

    let mut sets: Vec<String> = vec!["parent_id = ?".to_string(), "position = ?".to_string()];
    let mut values: Vec<SqlValue> = vec![
      match parent_id {
        Some(p) => SqlValue::Text(p.to_string()),
        None => SqlValue::Null,
      },
      SqlValue::Integer(next_pos),
    ];
    if parent_changed || position_changed {
      sets.push("structure_version = structure_version + 1".to_string());
    }
    if is_restored {
      let restore = restore.expect("is_restored implies restore is Some");
      let next_version = checked_next_version(row_version.unwrap_or(0))?;
      sets.push("deleted_at = NULL".to_string());
      sets.push("created_at = ?".to_string());
      sets.push("updated_at = ?".to_string());
      sets.push("version = ?".to_string());
      values.push(SqlValue::Text(restore.created_at.clone()));
      values.push(SqlValue::Text(restore.updated_at.clone()));
      values.push(SqlValue::Integer(next_version));
    }
    values.push(SqlValue::Text(id.clone()));
    let sql = format!("UPDATE pages SET {} WHERE id = ?", sets.join(", "));
    conn.execute(&sql, rusqlite::params_from_iter(values))?;
  }
  Ok(())
}

fn hierarchy_error(message: &str, status: u16) -> PageError {
  PageError::Hierarchy {
    message: message.to_string(),
    status,
  }
}

/// Moves a living page to `new_parent_id` at `new_position` (final
/// zero-based index after removing the page from its origin siblings;
/// clamped to the destination end when oversized) inside the CALLER's
/// transaction. Rejects self-moves and moves into own descendants;
/// the visited-ID walk also trips safely on corrupted cycles, with a
/// 10,000-step integrity ceiling — all verbatim from Bun.
pub fn move_page_core(
  conn: &mut Connection,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> PageResult<MovePageResult> {
  if !(0..=MAX_SAFE_JS_INT).contains(&new_position) {
    return Err(PageError::Validation(format!(
      "newPosition must be between 0 and {MAX_SAFE_JS_INT}"
    )));
  }
  let Some(existing_page) = get_page_core(conn, page_id)? else {
    return Err(hierarchy_error("Page not found", 404));
  };

  if let Some(parent) = new_parent_id {
    if get_page_core(conn, parent)?.is_none() {
      return Err(hierarchy_error("Parent page not found", 404));
    }
  }

  if new_parent_id == Some(page_id) {
    return Err(hierarchy_error("Cannot move a page into itself", 400));
  }

  if new_parent_id.is_some() {
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(page_id.to_string());
    let mut cursor: Option<String> = new_parent_id.map(str::to_string);
    let mut steps: i64 = 0;
    while let Some(current) = cursor {
      if visited.contains(&current) {
        return Err(hierarchy_error(
          "Cannot move a page into itself or its descendants",
          400,
        ));
      }
      visited.insert(current.clone());
      let next = get_parent_id_core(conn, &current)?;
      let Some(next) = next else {
        return Err(hierarchy_error("Parent page not found", 404));
      };
      cursor = next;
      steps += 1;
      if steps > 10_000 {
        return Err(hierarchy_error("Hierarchy integrity failure", 500));
      }
    }
  }

  let origin_parent_id = get_parent_id_core(conn, page_id)?.unwrap_or(None);
  let origin_siblings = list_child_refs_core(conn, origin_parent_id.as_deref())?;
  let without_page: Vec<SiblingRef> = origin_siblings
    .into_iter()
    .filter(|s| s.id != page_id)
    .collect();

  let same_parent = origin_parent_id.as_deref() == new_parent_id;
  let mut destination_siblings: Vec<SiblingRef> = if same_parent {
    without_page.clone()
  } else {
    list_child_refs_core(conn, new_parent_id)?
  };

  let clamped = new_position.max(0).min(destination_siblings.len() as i64);
  destination_siblings.insert(
    clamped as usize,
    SiblingRef {
      id: page_id.to_string(),
      position: clamped,
    },
  );

  if !same_parent {
    // The parent change is one structural mutation; the subsequent
    // position write for the same page must not bump the counter twice.
    let next_version = checked_next_version(existing_page.version)?;
    conn.execute(
      "UPDATE pages SET parent_id = ?, updated_at = ?, version = ?, structure_version = structure_version + 1 WHERE id = ?",
      params![new_parent_id, now_iso(), next_version, page_id],
    )?;
    reindex_siblings(conn, &without_page, None)?;
    reindex_siblings(conn, &destination_siblings, Some(page_id))?;
  } else {
    reindex_siblings(conn, &destination_siblings, None)?;
  }

  let moved_page = get_page_or_throw_core(conn, page_id)?;
  let final_origin_siblings = if same_parent {
    destination_siblings.clone()
  } else {
    list_child_refs_core(conn, origin_parent_id.as_deref())?
  };

  Ok(MovePageResult {
    page: moved_page,
    origin_parent_id: origin_parent_id.clone(),
    origin_siblings: if same_parent {
      destination_siblings.clone()
    } else {
      final_origin_siblings
    },
    destination_parent_id: new_parent_id.map(str::to_string),
    destination_siblings,
  })
}

/// Transactionally moves a living page (see core). Rolls back
/// completely on any failure.
pub fn move_page<'a>(
  worker: &'a DbWorker,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> impl std::future::Future<Output = PageResult<MovePageResult>> + Send + 'a {
  let page_id = page_id.to_string();
  let new_parent_id = new_parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| {
        move_page_core(c, &page_id, new_parent_id.as_deref(), new_position)
      })
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Internal page links (backlink index)
// ---------------------------------------------------------------------------
