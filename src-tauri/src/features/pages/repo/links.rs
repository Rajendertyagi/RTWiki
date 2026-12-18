use super::*;

/// Outgoing link targets, in deterministic order for snapshot comparison.
pub fn list_outgoing_link_targets_core(
  conn: &mut Connection,
  source_id: &str,
) -> PageResult<Vec<String>> {
  let mut stmt = conn
    .prepare_cached("SELECT target_id FROM page_links WHERE source_id = ? ORDER BY target_id")?;
  let mapped = stmt.query_map(params![source_id], |row| row.get::<_, String>(0))?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Outgoing link targets, in deterministic order.
pub fn list_outgoing_link_targets<'a>(
  worker: &'a DbWorker,
  source_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<String>>> + Send + 'a {
  let source_id = source_id.to_string();
  async move {
    run(worker, move |conn| {
      list_outgoing_link_targets_core(conn, &source_id)
    })
    .await
  }
}

/// Replaces a page's outgoing internal-link set atomically. Called on
/// every successful Rich Note content save (service layer, Round B);
/// targets may reference deleted pages (broken links), so no existence
/// check and no FK constraint apply. Caller owns the transaction.
pub fn replace_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
  target_ids: &[String],
) -> PageResult<()> {
  conn
    .prepare_cached("DELETE FROM page_links WHERE source_id = ?")?
    .execute(params![source_id])?;
  let mut insert =
    conn.prepare_cached("INSERT OR IGNORE INTO page_links (source_id, target_id) VALUES (?, ?)")?;
  for target_id in target_ids {
    insert.execute(params![source_id, target_id])?;
  }
  Ok(())
}

/// Copies outgoing links to a duplicated page (duplicate fidelity).
/// Caller owns the transaction (the duplicate core does).
pub fn copy_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
  new_id: &str,
) -> PageResult<()> {
  conn
    .prepare_cached(
      "INSERT OR IGNORE INTO page_links (source_id, target_id) SELECT ?, target_id FROM page_links WHERE source_id = ?",
    )?
    .execute(params![new_id, source_id])?;
  Ok(())
}

/// Living pages that link to `target_id`, newest-modified first, with
/// each source page's stored content. The content is selected by the
/// same JOIN that finds the rows, so the service's backlink snippet
/// needs no second per-row lookup.
pub fn list_backlinks_core(
  conn: &mut Connection,
  target_id: &str,
) -> PageResult<Vec<(BacklinkRef, String)>> {
  let mut stmt = conn.prepare_cached(
    "SELECT p.id, p.title, p.updated_at, p.content FROM page_links pl
     INNER JOIN pages p ON p.id = pl.source_id
     WHERE pl.target_id = ? AND p.deleted_at IS NULL
     ORDER BY p.updated_at DESC",
  )?;
  let mapped = stmt.query_map(params![target_id], |row| {
    Ok((
      BacklinkRef {
        id: row.get(0)?,
        title: row.get(1)?,
        updated_at: row.get(2)?,
      },
      row.get::<_, String>(3)?,
    ))
  })?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Living pages that link to `target_id`, newest-modified first.
/// (Snippets are added by the service layer, Round B.)
pub fn list_backlinks<'a>(
  worker: &'a DbWorker,
  target_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<BacklinkRef>>> + Send + 'a {
  let target_id = target_id.to_string();
  async move {
    run(worker, move |conn| {
      Ok(
        list_backlinks_core(conn, &target_id)?
          .into_iter()
          .map(|(row, _content)| row)
          .collect(),
      )
    })
    .await
  }
}

/// Living pages that this page links to (outgoing relationships).
pub fn list_outgoing_links_core(
  conn: &mut Connection,
  source_id: &str,
) -> PageResult<Vec<BacklinkRef>> {
  let mut stmt = conn.prepare_cached(
    "SELECT p.id, p.title, p.updated_at FROM page_links pl
     INNER JOIN pages p ON p.id = pl.target_id
     WHERE pl.source_id = ? AND p.deleted_at IS NULL
     ORDER BY p.updated_at DESC",
  )?;
  let mapped = stmt.query_map(params![source_id], |row| {
    Ok(BacklinkRef {
      id: row.get(0)?,
      title: row.get(1)?,
      updated_at: row.get(2)?,
    })
  })?;
  let mut out = Vec::new();
  for row in mapped {
    out.push(row?);
  }
  Ok(out)
}

/// Living pages that this page links to.
pub fn list_outgoing_links<'a>(
  worker: &'a DbWorker,
  source_id: &str,
) -> impl std::future::Future<Output = PageResult<Vec<BacklinkRef>>> + Send + 'a {
  let source_id = source_id.to_string();
  async move {
    run(worker, move |conn| {
      list_outgoing_links_core(conn, &source_id)
    })
    .await
  }
}

/// Incoming-link counts for a set of target pages, from ONE aggregate
/// query per 500-id chunk over the `idx_page_links_target` index —
/// never one lookup per row. Only living sources count. Targets with
/// no incoming links are absent from the map; callers default to 0.
/// An empty id list issues no query at all.
pub fn count_backlinks_by_target_core(
  conn: &mut Connection,
  target_ids: &[String],
) -> PageResult<HashMap<String, i64>> {
  let mut counts: HashMap<String, i64> = HashMap::new();
  if target_ids.is_empty() {
    return Ok(counts);
  }
  let mut seen: HashSet<&str> = HashSet::new();
  let mut unique: Vec<&str> = Vec::new();
  for id in target_ids {
    if seen.insert(id.as_str()) {
      unique.push(id.as_str());
    }
  }
  for chunk in unique.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(", ");
    let sql = format!(
      "SELECT pl.target_id AS target_id, COUNT(*) AS c FROM page_links pl
       INNER JOIN pages p ON p.id = pl.source_id
       WHERE pl.target_id IN ({placeholders}) AND p.deleted_at IS NULL
       GROUP BY pl.target_id"
    );
    // Dynamic SQL: one placeholder per chunked id (up to 500), so every
    // chunk length is a distinct statement and caching would only churn
    // the 64-slot LRU of fixed hot statements.
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in mapped {
      let (target_id, count) = row?;
      counts.insert(target_id, count);
    }
  }
  Ok(counts)
}

/// Incoming-link counts for a set of target pages (see core).
pub fn count_backlinks_by_target<'a>(
  worker: &'a DbWorker,
  target_ids: &[String],
) -> impl std::future::Future<Output = PageResult<HashMap<String, i64>>> + Send + 'a {
  let target_ids = target_ids.to_vec();
  async move {
    run(worker, move |conn| {
      count_backlinks_by_target_core(conn, &target_ids)
    })
    .await
  }
}
