use super::*;

/// Arguments for [`create_page_core`] (Bun `createPage` parameters).
#[derive(Debug, Clone)]
pub struct CreatePageCoreArgs {
  pub id: String,
  pub title: String,
  pub page_type: PageType,
  pub content: String,
  /// Searchable text for the new `search_index` row. Computed by the
  /// service layer (Round B); the repository stores it verbatim.
  pub search_content: String,
  pub parent_id: Option<String>,
  pub position: i64,
  pub icon: Option<NoteIcon>,
  pub color: Option<NoteColor>,
  pub is_template: bool,
  pub is_snippet: bool,
}

/// Inserts a page row (version 1) and its search row, then returns the
/// stored page. No transaction — Bun's `createPage` runs two bare
/// statements and the service owns the surrounding `BEGIN IMMEDIATE`.
/// Identity values are typed enums here, which subsumes Bun's runtime
/// `UnknownNoteIdentityError` guard for typed callers; untyped
/// boundaries use [`NoteIcon::parse`]/[`NoteColor::parse`].
pub fn create_page_core(conn: &mut Connection, args: &CreatePageCoreArgs) -> PageResult<Page> {
  ensure_safe_js_int(args.position, 0, "position")?;
  let now = now_iso();
  let preview_text =
    crate::features::pages::preview::extract_page_preview_text(args.page_type, &args.content);
  conn.execute(
    "INSERT INTO pages
       (id, title, content, preview_text, page_type, parent_id, position, created_at, updated_at, version, icon, color, is_template, is_snippet)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?)",
    params![
      args.id,
      args.title,
      args.content,
      preview_text,
      args.page_type.as_str(),
      args.parent_id,
      args.position,
      now,
      now,
      args.icon.map(|i| i.as_str()),
      args.color.map(|c| c.as_str()),
      if args.is_template { 1 } else { 0 },
      if args.is_snippet { 1 } else { 0 },
    ],
  )?;
  conn.execute(
    "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)",
    params![args.id, args.title, args.search_content],
  )?;
  get_page_or_throw_core(conn, &args.id)
}

/// Inserts a page and its search row (see [`create_page_core`]).
pub async fn create_page(worker: &DbWorker, args: CreatePageCoreArgs) -> PageResult<Page> {
  run(worker, move |conn| create_page_core(conn, &args)).await
}

/// Next free position at the end of the given parent's living children.
pub fn next_child_position_core(conn: &mut Connection, parent_id: Option<&str>) -> PageResult<i64> {
  let max_pos: Option<i64> = conn.query_row(
    "SELECT MAX(position) AS pos FROM pages WHERE parent_id IS ? AND deleted_at IS NULL",
    params![parent_id],
    |row| row.get(0),
  )?;
  match max_pos {
    None => Ok(0),
    Some(max) => {
      let next = max.checked_add(1).ok_or_else(|| {
        PageError::Database(CoreError::IntegrityFailed(format!(
          "page position {max} cannot increment within JavaScript safe-integer range"
        )))
      })?;
      ensure_safe_js_int(next, 0, "position")
    }
  }
}

/// Next free position at the end of the given parent's living children.
pub fn next_child_position<'a>(
  worker: &'a DbWorker,
  parent_id: Option<&str>,
) -> impl std::future::Future<Output = PageResult<i64>> + Send + 'a {
  let parent_id = parent_id.map(str::to_string);
  async move {
    run(worker, move |conn| {
      next_child_position_core(conn, parent_id.as_deref())
    })
    .await
  }
}

const GET_PAGE_SQL: &str = concat!(
  "SELECT ",
  page_columns!(),
  " FROM pages WHERE id = ? AND deleted_at IS NULL"
);

const GET_PAGE_INCLUDING_TRASHED_SQL: &str =
  concat!("SELECT ", page_columns!(), " FROM pages WHERE id = ?");

/// Living page by id, or `None` (trashed pages are invisible here).
pub fn get_page_core(conn: &mut Connection, id: &str) -> PageResult<Option<Page>> {
  let mut stmt = conn.prepare_cached(GET_PAGE_SQL)?;
  let mut rows = stmt.query(params![id])?;
  let row = match rows.next()? {
    Some(row) => Some(row_to_page(row)?),
    None => None,
  };
  Ok(row)
}

/// Living page by id, or `None`.
pub fn get_page<'a>(
  worker: &'a DbWorker,
  id: &str,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move { run(worker, move |conn| get_page_core(conn, &id)).await }
}

/// Page by id in any state (including trashed); restore cores read
/// through this. Not a Bun export — Bun's restore cores query inline.
/// `pub(crate)` for the Round B service layer (visibility only).
pub(crate) fn get_page_including_trashed(
  conn: &mut Connection,
  id: &str,
) -> PageResult<Option<Page>> {
  let mut stmt = conn.prepare_cached(GET_PAGE_INCLUDING_TRASHED_SQL)?;
  let mut rows = stmt.query(params![id])?;
  let row = match rows.next()? {
    Some(row) => Some(row_to_page(row)?),
    None => None,
  };
  Ok(row)
}

/// Living page by id, or [`PageError::NotFound`] (Bun `getPageOrThrow`).
pub fn get_page_or_throw_core(conn: &mut Connection, id: &str) -> PageResult<Page> {
  get_page_core(conn, id)?.ok_or_else(|| PageError::NotFound(id.to_string()))
}

/// Living page by id, or [`PageError::NotFound`].
pub fn get_page_or_throw<'a>(
  worker: &'a DbWorker,
  id: &str,
) -> impl std::future::Future<Output = PageResult<Page>> + Send + 'a {
  let id = id.to_string();
  async move { run(worker, move |conn| get_page_or_throw_core(conn, &id)).await }
}

/// Fields for [`update_page_core`] (Bun's `fields` object). `version`
/// is the version the writer read — required, there is no unguarded
/// write. `icon`/`color`: outer `None` = omitted (untouched), inner
/// `None` = clear to unset.
#[derive(Debug, Clone, Default)]
pub struct UpdatePageCoreFields {
  pub title: Option<String>,
  pub content: Option<String>,
  pub page_type: Option<PageType>,
  pub search_content: Option<String>,
  pub icon: Option<Option<NoteIcon>>,
  pub color: Option<Option<NoteColor>>,
  pub is_template: Option<bool>,
  pub is_snippet: Option<bool>,
  pub version: i64,
}

/// Applies a partial update guarded by an optimistic lock: one
/// compare-and-swap `UPDATE … WHERE id = ? AND version = ?`, so a
/// superseded writer matches no row, changes nothing, and is reported
/// as [`PageError::VersionConflict`]. A request changing no field is a
/// no-op returning the stored page without writing or bumping.
/// Caller owns the transaction (Bun `updatePageCore`); the search row
/// is upserted in the same unit with `search_content` when supplied,
/// else the stored content (Bun's legacy fallback).
pub fn update_page_core(
  conn: &mut Connection,
  id: &str,
  fields: &UpdatePageCoreFields,
) -> PageResult<Option<Page>> {
  if !(1..=MAX_SAFE_JS_INT).contains(&fields.version) {
    return Err(PageError::Validation(
      "A page version is required: reload the page and try again".to_string(),
    ));
  }
  let Some(existing) = get_page_core(conn, id)? else {
    return Ok(None);
  };

  let mut sets: Vec<String> = Vec::new();
  let mut values: Vec<SqlValue> = Vec::new();
  if let Some(title) = &fields.title {
    sets.push("title = ?".to_string());
    values.push(SqlValue::Text(title.clone()));
  }
  if let Some(content) = &fields.content {
    sets.push("content = ?".to_string());
    values.push(SqlValue::Text(content.clone()));
  }
  if let Some(page_type) = &fields.page_type {
    // Typed enum: Bun's runtime `UnknownPageTypeError` guard is
    // subsumed (see `create_page_core`).
    sets.push("page_type = ?".to_string());
    values.push(SqlValue::Text(page_type.as_str().to_string()));
  }
  if fields.content.is_some() || fields.page_type.is_some() {
    let effective_type = fields.page_type.unwrap_or(existing.page_type);
    let effective_content = fields.content.as_deref().unwrap_or(&existing.content);
    let preview_text =
      crate::features::pages::preview::extract_page_preview_text(effective_type, effective_content);
    sets.push("preview_text = ?".to_string());
    values.push(SqlValue::Text(preview_text));
  }
  if let Some(icon) = &fields.icon {
    sets.push("icon = ?".to_string());
    values.push(match icon {
      Some(i) => SqlValue::Text(i.as_str().to_string()),
      None => SqlValue::Null,
    });
  }
  if let Some(color) = &fields.color {
    sets.push("color = ?".to_string());
    values.push(match color {
      Some(c) => SqlValue::Text(c.as_str().to_string()),
      None => SqlValue::Null,
    });
  }
  if let Some(is_template) = fields.is_template {
    sets.push("is_template = ?".to_string());
    values.push(SqlValue::Integer(if is_template { 1 } else { 0 }));
  }
  if let Some(is_snippet) = fields.is_snippet {
    sets.push("is_snippet = ?".to_string());
    values.push(SqlValue::Integer(if is_snippet { 1 } else { 0 }));
  }

  if sets.is_empty() {
    return Ok(Some(existing));
  }

  if existing.version != fields.version {
    return Err(PageError::VersionConflict {
      expected: fields.version,
      actual: existing.version,
    });
  }
  let next_version = checked_next_version(existing.version)?;

  sets.push("updated_at = ?".to_string());
  values.push(SqlValue::Text(now_iso()));
  sets.push("version = ?".to_string());
  values.push(SqlValue::Integer(next_version));
  values.push(SqlValue::Text(id.to_string()));
  values.push(SqlValue::Integer(fields.version));

  let sql = format!(
    "UPDATE pages SET {} WHERE id = ? AND version = ?",
    sets.join(", ")
  );
  // Dynamic SQL: the SET list is assembled from the supplied fields (up
  // to 127 column combinations), so caching would only churn the 64-slot
  // LRU of fixed hot statements.
  let changes = conn
    .prepare(&sql)?
    .execute(rusqlite::params_from_iter(values))?;
  if changes == 0 {
    // The row is still there (checked above on this serialized
    // connection), so zero changes means the version moved on.
    let actual = get_page_or_throw_core(conn, id)?.version;
    return Err(PageError::VersionConflict {
      expected: fields.version,
      actual,
    });
  }

  let updated = get_page_or_throw_core(conn, id)?;
  let indexed_content = fields.search_content.as_deref().unwrap_or(&updated.content);
  conn
    .prepare_cached(
      "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?) ON CONFLICT(page_id) DO UPDATE SET title = ?, content = ?",
    )?
    .execute(params![id, updated.title, indexed_content, updated.title, indexed_content])?;
  Ok(Some(updated))
}

/// Transactional CAS update (Bun `updatePage` wrapper).
pub fn update_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  fields: UpdatePageCoreFields,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| update_page_core(c, &id, &fields))
    })
    .await
  }
}

/// Replaces only a page's search row, leaving the page (and its
/// version) untouched — re-indexing must not masquerade as a user
/// edit. A never-indexed living page gets a fresh row titled from the
/// page itself; a missing/trashed page gets none. No transaction
/// (Bun parity: two bare statements).
pub fn reindex_page_search_core(
  conn: &mut Connection,
  id: &str,
  search_content: &str,
) -> PageResult<()> {
  conn
    .prepare_cached("UPDATE search_index SET content = ? WHERE page_id = ?")?
    .execute(params![search_content, id])?;
  conn
    .prepare_cached(
      "INSERT INTO search_index (page_id, title, content)
     SELECT id, title, ? FROM pages WHERE id = ? AND deleted_at IS NULL
     ON CONFLICT(page_id) DO UPDATE SET content = excluded.content",
    )?
    .execute(params![search_content, id])?;
  Ok(())
}

/// Replaces only a page's search row (see core).
pub fn reindex_page_search<'a>(
  worker: &'a DbWorker,
  id: &str,
  search_content: &str,
) -> impl std::future::Future<Output = PageResult<()>> + Send + 'a {
  let id = id.to_string();
  let search_content = search_content.to_string();
  async move {
    run(worker, move |conn| {
      reindex_page_search_core(conn, &id, &search_content)
    })
    .await
  }
}

/// Duplicates a living page immediately after the source among the
/// same parent's living children (later siblings shift down, bumping
/// their `structure_version`). The copy keeps the source version,
/// icon and colour, but template/snippet flags are deliberately NOT
/// copied. Outgoing links are copied for rich pages inside the same
/// transaction, so a failed link copy rolls the whole duplicate back.
/// This core owns its `BEGIN IMMEDIATE`, exactly like Bun's
/// `duplicatePage` (which has no separate core/wrapper split).
pub fn duplicate_page_core(
  conn: &mut Connection,
  id: &str,
  search_content: Option<&str>,
) -> PageResult<Option<Page>> {
  let Some(source) = get_page_core(conn, id)? else {
    return Ok(None);
  };
  let new_id = Uuid::new_v4().to_string();
  let now = now_iso();
  let copy_title = format!("{} - Copy", source.title);

  let copy_position = source
    .position
    .checked_add(1)
    .ok_or_else(|| {
      PageError::Database(CoreError::IntegrityFailed(format!(
        "page position {} cannot increment within JavaScript safe-integer range",
        source.position
      )))
    })
    .and_then(|pos| ensure_safe_js_int(pos, 0, "position"))?;

  with_immediate_tx(conn, |conn| {
    let max_later_position: Option<i64> = conn.query_row(
      "SELECT MAX(position) FROM pages WHERE parent_id IS ? AND deleted_at IS NULL AND position > ?",
      params![source.parent_id, source.position],
      |row| row.get(0),
    )?;
    if let Some(max_pos) = max_later_position {
      let shifted = max_pos
        .checked_add(1)
        .ok_or_else(|| {
          PageError::Database(CoreError::IntegrityFailed(format!(
            "sibling position {max_pos} cannot increment within JavaScript safe-integer range"
          )))
        })
        .and_then(|pos| ensure_safe_js_int(pos, 0, "position"))?;
      let _ = shifted;
    }
    conn.execute(
      "UPDATE pages SET position = position + 1, structure_version = structure_version + 1 WHERE parent_id IS ? AND deleted_at IS NULL AND position > ?",
      params![source.parent_id, source.position],
    )?;
    let preview_text =
      crate::features::pages::preview::extract_page_preview_text(source.page_type, &source.content);
    conn.execute(
      "INSERT INTO pages
         (id, title, content, preview_text, page_type, parent_id, position, created_at, updated_at, version, icon, color, is_template, is_snippet)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0)",
      params![
        new_id,
        copy_title,
        source.content,
        preview_text,
        source.page_type.as_str(),
        source.parent_id,
        copy_position,
        now,
        now,
        source.version,
        source.icon.map(|i| i.as_str()),
        source.color.map(|c| c.as_str()),
      ],
    )?;
    conn.execute(
      "INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)",
      params![
        new_id,
        copy_title,
        search_content.unwrap_or(&source.content)
      ],
    )?;
    if source.page_type == PageType::Rich {
      copy_outgoing_links_core(conn, id, &new_id)?;
    }
    Ok::<(), PageError>(())
  })?;
  Ok(Some(get_page_or_throw_core(conn, &new_id)?))
}

/// Duplicates a living page (see core). `search_content` is computed
/// by the service layer; `None` falls back to the stored content.
pub fn duplicate_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  search_content: Option<String>,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      duplicate_page_core(conn, &id, search_content.as_deref())
    })
    .await
  }
}

// ---------------------------------------------------------------------------
// Soft delete / restore / permanent delete
// ---------------------------------------------------------------------------
