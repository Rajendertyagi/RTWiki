use super::*;

/// Escapes `\`, `%` and `_` for a `LIKE … ESCAPE '\'` pattern (Bun
/// `escapeLikeTerm`): wildcards in the search term match literally.
fn escape_like_term(term: &str) -> String {
  let mut out = String::with_capacity(term.len());
  for ch in term.chars() {
    if matches!(ch, '\\' | '%' | '_') {
      out.push('\\');
    }
    out.push(ch);
  }
  out
}

/// Lists living pages, newest-updated first, optionally filtered by a
/// `LIKE` substring over `search_index` title/content and/or the
/// template/snippet flags. Trashed pages are excluded by every branch.
/// The `rowid` tie-break on `updated_at` is copied verbatim from Bun,
/// including its caveat: `rowid` is not preserved by `VACUUM INTO`, so
/// pages sharing a millisecond timestamp can reorder across a backup
/// restore (content unaffected; see docs/BACKUP_PLAN.md 3.3). SQLite
/// `LIKE` is ASCII case-insensitive by default, as in Bun.
pub fn list_pages_core(
  conn: &mut Connection,
  options: &ListPagesOptions,
) -> PageResult<PageListResult> {
  let mut flag_conditions: Vec<&str> = Vec::new();
  if options.template {
    flag_conditions.push("is_template = 1");
  }
  if options.snippet {
    flag_conditions.push("is_snippet = 1");
  }
  let flag_suffix = if flag_conditions.is_empty() {
    String::new()
  } else {
    format!(" AND {}", flag_conditions.join(" AND "))
  };

  let search_term = options
    .search
    .as_deref()
    .map(js_trim)
    .filter(|t| !t.is_empty());
  if let Some(term) = search_term {
    let like_term = format!("%{}%", escape_like_term(term));
    let sql = format!(
      "SELECT {PAGE_SUMMARY_COLUMNS_ALIASED}
       FROM pages p INNER JOIN search_index si ON si.page_id = p.id
       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\'){flag_suffix}
       ORDER BY p.updated_at DESC, p.rowid DESC LIMIT ? OFFSET ?"
    );
    let mut pages = Vec::new();
    {
      let mut stmt = conn.prepare_cached(&sql)?;
      let mut rows = stmt.query(params![like_term, like_term, options.limit, options.offset])?;
      while let Some(row) = rows.next()? {
        pages.push(row_to_page_summary(row, None)?);
      }
    }
    let count_sql = format!(
      "SELECT COUNT(*) as count FROM pages p INNER JOIN search_index si ON si.page_id = p.id
       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\'){flag_suffix}"
    );
    // Same statement family as the select above: the flag suffix bounds it
    // to four variants, so it belongs in the cache rather than churning it.
    let total: i64 = {
      let mut stmt = conn.prepare_cached(&count_sql)?;
      stmt.query_row(params![like_term, like_term], |row| row.get(0))?
    };
    let total = ensure_safe_js_int(total, 0, "total")?;
    return Ok(PageListResult { pages, total });
  }

  let sql = format!(
    "SELECT {PAGE_SUMMARY_COLUMNS} FROM pages WHERE deleted_at IS NULL{flag_suffix} ORDER BY updated_at DESC, rowid DESC LIMIT ? OFFSET ?"
  );
  let mut pages = Vec::new();
  {
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![options.limit, options.offset])?;
    while let Some(row) = rows.next()? {
      pages.push(row_to_page_summary(row, None)?);
    }
  }
  let count_sql =
    format!("SELECT COUNT(*) as count FROM pages WHERE deleted_at IS NULL{flag_suffix}");
  let total: i64 = {
    let mut stmt = conn.prepare_cached(&count_sql)?;
    stmt.query_row([], |row| row.get(0))?
  };
  let total = ensure_safe_js_int(total, 0, "total")?;
  Ok(PageListResult { pages, total })
}

/// Complete living page tree snapshot with snapshot-consistent `backlinkCount`
/// in one single SQL statement (selected by WP-2-B3 benchmark over chunked `IN`
/// and two-query approaches). Strictly never selects `content`.
const LIST_TREE_PAGES_SQL: &str = concat!(
  "WITH bl AS (
     SELECT pl.target_id, COUNT(*) AS c
     FROM page_links pl
     INNER JOIN pages src ON src.id = pl.source_id
     WHERE src.deleted_at IS NULL
     GROUP BY pl.target_id
   )
   SELECT ",
  page_summary_columns_aliased!(),
  ", COALESCE(bl.c, 0) AS backlink_count
   FROM pages p
   LEFT JOIN bl ON bl.target_id = p.id
   WHERE p.deleted_at IS NULL
   ORDER BY p.parent_id, p.position, p.id"
);

/// Returns all living pages as `PageSummary` ordered deterministically by
/// `(parent_id, position, id)` with snapshot-consistent `backlink_count`.
pub fn list_tree_pages_core(conn: &mut Connection) -> PageResult<PageListResult> {
  let mut stmt = conn.prepare_cached(LIST_TREE_PAGES_SQL)?;
  let mut rows = stmt.query([])?;
  let mut pages = Vec::new();
  while let Some(row) = rows.next()? {
    let backlink_count: i64 = row.get(15)?;
    pages.push(row_to_page_summary(row, Some(backlink_count))?);
  }
  let total = ensure_safe_js_int(pages.len() as i64, 0, "total")?;
  Ok(PageListResult { pages, total })
}

/// Returns the complete living tree snapshot in one `DbWorker` read closure.
pub async fn list_tree_pages(worker: &DbWorker) -> PageResult<PageListResult> {
  run(worker, list_tree_pages_core).await
}

/// Lists living pages (see core). Backlink counts are merged by the
/// service layer (Round B), not here.
pub fn list_pages<'a>(
  worker: &'a DbWorker,
  options: &ListPagesOptions,
) -> impl std::future::Future<Output = PageResult<PageListResult>> + Send + 'a {
  let options = options.clone();
  async move { run(worker, move |conn| list_pages_core(conn, &options)).await }
}

// ---------------------------------------------------------------------------
// Hierarchy primitives (caller owns the transaction, as in Bun)
// ---------------------------------------------------------------------------
