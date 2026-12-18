use super::*;

/// Captures a pre-mutation snapshot inside the caller's transaction.
/// The searchable text is always recomputed through the one shared
/// extractor by the caller, never copied from raw page JSON. Returns
/// the new revision id. (Bun validates the capture-kind string; the
/// Rust enum makes an invalid kind unrepresentable.)
pub fn capture_revision_core(
  conn: &mut Connection,
  page: &Page,
  search_content: &str,
  capture_kind: RevisionCaptureKind,
  actor: RecoveryActor,
  children_snapshot: Option<&str>,
  links_snapshot: Option<&str>,
) -> PageResult<String> {
  let id = Uuid::new_v4().to_string();
  repo::insert_revision_core(
    conn,
    &RevisionSnapshot {
      id: id.clone(),
      page_id: page.id.clone(),
      version: page.version,
      title: page.title.clone(),
      content: page.content.clone(),
      page_type: page.page_type,
      parent_id: page.parent_id.clone(),
      position: page.position,
      search_content: Some(search_content.to_string()),
      children_snapshot: children_snapshot.map(str::to_string),
      links_snapshot: links_snapshot.map(str::to_string),
      capture_kind,
      actor: Some(actor),
      captured_at: repo::now_iso(),
      created_at: page.created_at.clone(),
      icon: page.icon,
      color: page.color,
      is_template: page.is_template,
      is_snippet: page.is_snippet,
    },
  )?;
  Ok(id)
}

/// Records one committed recovery operation. The chain rule is enforced
/// here: the newest still-open operation for the page gets this
/// operation's `before_revision_id` as its `after_revision_id`, so one
/// revision can be referenced by two operations and the retention
/// prune must check both. Returns the new operation id.
pub fn log_operation_core(
  conn: &mut Connection,
  kind: OperationKind,
  target_page_id: Option<&str>,
  before_revision_id: Option<&str>,
  actor: RecoveryActor,
) -> PageResult<String> {
  if before_revision_id.is_some() && target_page_id.is_some() {
    // Fixed SQL run on every update/trash/restore: keep it cached, scoped
    // so the borrow ends before the insert below uses the connection.
    {
      let mut stmt = conn.prepare_cached(
        "UPDATE operation_log SET after_revision_id = ?
         WHERE id = (
           SELECT id FROM operation_log
           WHERE target_page_id = ? AND after_revision_id IS NULL
           ORDER BY created_at DESC, rowid DESC LIMIT 1
         )",
      )?;
      stmt.execute(params![before_revision_id, target_page_id])?;
    }
  }
  let id = Uuid::new_v4().to_string();
  repo::insert_operation_core(
    conn,
    &OperationRecord {
      id: id.clone(),
      operation_kind: kind,
      target_page_id: target_page_id.map(str::to_string),
      target_attachment_id: None,
      before_revision_id: before_revision_id.map(str::to_string),
      after_revision_id: None,
      actor: Some(actor),
      status: OperationStatus::Committed,
      created_at: repo::now_iso(),
    },
  )?;
  Ok(id)
}

// ---------------------------------------------------------------------------
// Canonical content validation (shared schemas, service write paths)
// ---------------------------------------------------------------------------
