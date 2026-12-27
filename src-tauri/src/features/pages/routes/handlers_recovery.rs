use super::*;

/// `GET /api/pages/trash` (`pages.ts:347-355`).
pub(crate) async fn list_trash(State(state): State<Arc<AppState>>) -> Response {
  match service::list_trashed_pages(&state.db).await {
    Ok(result) => Json(json!({"pages": result.pages, "total": result.total})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

pub(super) fn backlink_entries(entries: &[service::BacklinkEntry]) -> Vec<Value> {
  entries
    .iter()
    .map(|entry| json!({"id": entry.id, "title": entry.title, "snippet": entry.snippet}))
    .collect()
}

/// `GET /api/pages/{id}/backlinks` (`pages.ts:569-578`).
pub(crate) async fn list_backlinks(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_backlinks(&state.db, &id).await {
    Ok(entries) => Json(json!({"backlinks": backlink_entries(&entries)})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `GET /api/pages/{id}/links` (`pages.ts:581-590`).
pub(crate) async fn list_links(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_outgoing_links(&state.db, &id).await {
    Ok(entries) => Json(json!({"links": backlink_entries(&entries)})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `GET /api/pages/{id}/revisions` (`pages.ts:594-606`). The
/// existence probe includes trashed pages, as Bun's raw
/// `SELECT 1 FROM pages` does.
pub(crate) async fn list_revisions(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::page_exists_including_trashed(&state.db, &id).await {
    Ok(true) => {}
    Ok(false) => {
      return json_error(
        StatusCode::NOT_FOUND,
        ApiErrorCode::NotFound,
        "Page not found",
      )
    }
    Err(err) => return page_error_response_with_logger(&err, &state.logger),
  }
  match service::list_page_revisions(&state.db, &id, None).await {
    Ok(revisions) => Json(json!({"revisions": revisions})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/{id}/revisions/{revId}/restore` (`pages.ts:610-626`).
pub(crate) async fn restore_revision(
  State(state): State<Arc<AppState>>,
  Path((id, rev_id)): Path<(String, String)>,
) -> Response {
  let input = RestorePageInput {
    revision_id: Some(rev_id),
    actor: None,
    require_trashed: false,
  };
  match service::restore_page(&state.db, &id, &input).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found in trash",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `DELETE /api/pages/{id}/permanent` (`pages.ts:833-853`).
pub(crate) async fn permanent_delete(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  if query_first(req.uri().query(), "confirm").as_deref() != Some("permanent") {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Permanent deletion requires confirmation",
      ApiErrorCode::ConfirmationRequired,
    );
  }
  match service::permanently_delete_page(&state.db, &id, None).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found in trash",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `GET /api/recovery/operations` (`recovery.ts:24-31`).
pub(crate) async fn list_operations(State(state): State<Arc<AppState>>) -> Response {
  match service::list_recovery_operations(&state.db, MAX_OPERATIONS_RETURNED).await {
    Ok(operations) => Json(json!({"operations": operations})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

// ---------------------------------------------------------------------------
// Routers (mounted by `http/router.rs` under Bun's prefixes)
// ---------------------------------------------------------------------------
