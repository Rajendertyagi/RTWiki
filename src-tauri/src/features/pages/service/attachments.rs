use super::*;

/// Every attachment id referenced by stored content, de-duplicated in
/// first-appearance order. The id shape is matched loosely — an id
/// anywhere in the content is a reference, however it was written
/// (`/\/api\/attachments\/([A-Za-z0-9_-]{1,64})/g`).
pub fn attachment_ids_in_content(content: &str) -> Vec<String> {
  const PREFIX: &str = "/api/attachments/";
  let bytes = content.as_bytes();
  let mut seen: HashSet<String> = HashSet::new();
  let mut ordered: Vec<String> = Vec::new();
  let mut from = 0usize;
  while from < bytes.len() {
    let Some(rel) = content[from..].find(PREFIX) else {
      break;
    };
    let start = from + rel + PREFIX.len();
    let mut end = start;
    while end < bytes.len()
      && end - start < 64
      && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
    {
      end += 1;
    }
    if end > start {
      let id = &content[start..end];
      if seen.insert(id.to_string()) {
        ordered.push(id.to_string());
      }
      from = end;
    } else {
      // No id at this prefix: the regex engine advances one character
      // and retries, so the next prefix occurrence is the next chance.
      from = from + rel + 1;
    }
  }
  ordered
}

/// The extracted text of the **living** attachments a page references,
/// in the page's own order. Dangling references and empty texts are
/// skipped; a soft-deleted attachment's text stops being findable the
/// moment it enters the trash. Chunked at 500 bound variables, as Bun.
pub(super) fn attachment_text_for_content_core(
  conn: &mut Connection,
  content: &str,
) -> PageResult<Vec<String>> {
  let ids = attachment_ids_in_content(content);
  if ids.is_empty() {
    return Ok(Vec::new());
  }
  let mut by_id: HashMap<String, String> = HashMap::new();
  for chunk in ids.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(", ");
    let sql = format!(
      "SELECT id, extracted_text FROM attachments
       WHERE id IN ({placeholders}) AND deleted_at IS NULL
         AND extracted_text IS NOT NULL AND extracted_text <> ''"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
    })?;
    for row in mapped {
      let (id, text) = row?;
      by_id.insert(id, text.unwrap_or_default());
    }
  }
  let mut out = Vec::new();
  for id in &ids {
    if let Some(text) = by_id.get(id) {
      if !text.is_empty() {
        out.push(text.clone());
      }
    }
  }
  Ok(out)
}

/// The ids of every page whose content references the given attachment
/// (LIKE prefilter, then regex confirmation — the same two-step Bun
/// uses because a parameter cannot be interpolated into the pattern).
/// Includes trashed pages, exactly as Bun's query does.
pub(crate) fn page_ids_referencing_attachment_core(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<Vec<String>> {
  // Fixed SQL read (the attachment id is a parameter, not interpolated):
  // cache it rather than re-preparing on every attachment removal.
  let mut stmt = conn.prepare_cached(
    "SELECT id, content FROM pages
     WHERE content LIKE '%' || ? || '%'
       AND content LIKE '%/api/attachments/%'",
  )?;
  let mapped = stmt.query_map(params![attachment_id], |row| {
    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
  })?;
  let mut confirmed = Vec::new();
  for row in mapped {
    let (id, content) = row?;
    if attachment_ids_in_content(&content)
      .iter()
      .any(|found| found == attachment_id)
    {
      confirmed.push(id);
    }
  }
  Ok(confirmed)
}

/// A page's complete searchable representation: its own text plus the
/// extracted text of every document it references. **The one place a
/// search row is computed** — every create, update, duplicate and
/// reindex goes through here. Caller owns the transaction (the
/// attachment lookup reads on the same connection).
pub fn search_content_for_page_core(
  conn: &mut Connection,
  page_type: &PageType,
  stored_content: &str,
) -> PageResult<String> {
  let own = extract_searchable_content(page_type, stored_content);
  let attachment_texts = attachment_text_for_content_core(conn, stored_content)?;
  Ok(compose_searchable_content(&own, &attachment_texts))
}

/// Recomputes the search rows of pages whose text may have changed
/// because an attachment was removed from underneath them. Bun opens
/// no transaction here (bare statements); preserved. Returns the
/// number of pages referencing the attachment (including trashed ones,
/// which are counted but not reindexed — Bun parity).
pub fn reindex_pages_referencing_attachment_core(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<usize> {
  let page_ids = page_ids_referencing_attachment_core(conn, attachment_id)?;
  for page_id in &page_ids {
    let Some(page) = repo::get_page_core(conn, page_id)? else {
      continue;
    };
    let search_content = search_content_for_page_core(conn, &page.page_type, &page.content)?;
    repo::reindex_page_search_core(conn, page_id, &search_content)?;
  }
  Ok(page_ids.len())
}

/// Recomputes search rows for pages referencing an attachment (see core).
pub async fn reindex_pages_referencing_attachment(
  worker: &DbWorker,
  attachment_id: &str,
) -> PageResult<usize> {
  let attachment_id = attachment_id.to_string();
  repo::run(worker, move |conn| {
    reindex_pages_referencing_attachment_core(conn, &attachment_id)
  })
  .await
}

// ---------------------------------------------------------------------------
// Revision capture and operation logging (Bun `*Core` functions)
// ---------------------------------------------------------------------------
