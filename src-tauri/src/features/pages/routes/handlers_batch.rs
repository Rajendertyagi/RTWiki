use super::*;

/// `POST /api/pages/batch` (`pages.ts:195-229`).
#[utoipa::path(
  post,
  path = "/api/pages/batch",
  operation_id = "postApiPagesBatch",
  tags = ["ai-safe"],
  summary = "Create several related pages atomically",
  description = "Creates multiple pages in one transaction. If any item fails validation, no page is created.",
  request_body(content = inline(BatchCreateBody), content_type = "application/json"),
  responses(
    (status = 201, description = "Created pages"),
    (status = 400, description = "Invalid input; nothing was created"),
  )
)]
pub(crate) async fn create_pages_batch(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let inputs = match (|| -> Result<Vec<CreatePageInput>, String> {
    let obj = body_object(&body)?;
    let items = array_field(obj, "pages", 1, MAX_BATCH_PAGES)?;
    let mut inputs = Vec::with_capacity(items.len());
    for item in items {
      inputs.push(parse_create_page(item)?);
    }
    Ok(inputs)
  })() {
    Ok(inputs) => inputs,
    Err(message) => return validation_error(&message),
  };
  match service::create_pages_batch(&state.db, &inputs).await {
    Ok(pages) => (StatusCode::CREATED, Json(json!({"pages": pages}))).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/batch-delete` (`pages.ts:237-265`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-delete",
  operation_id = "postApiPagesBatchDelete",
  tags = ["ai-safe"],
  summary = "Move several pages to the trash",
  description = "Soft-deletes multiple pages in one transaction, deepest-first, so every requested living id is trashed — including a descendant whose ancestor is also in the batch. Unknown and already-trashed ids are skipped; skipped ids are those absent from trashedIds.",
  request_body(content = inline(BatchDeleteBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Trashed page ids ({ trashedIds, total })"),
    (status = 400, description = "Invalid input; nothing was trashed"),
  )
)]
pub(crate) async fn batch_delete(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let ids = match parse_id_list(&body, MAX_BATCH_DELETE_PAGES) {
    Ok(ids) => ids,
    Err(message) => return validation_error(&message),
  };
  match service::soft_delete_pages(&state.db, &ids, None).await {
    Ok(trashed_ids) => {
      let total = trashed_ids.len();
      Json(json!({"trashedIds": trashed_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/batch-move` (`pages.ts:272-304`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-move",
  operation_id = "postApiPagesBatchMove",
  tags = ["ai-safe"],
  summary = "Move several pages in the hierarchy",
  description = "Moves multiple pages in one transaction. By default (preserveSubtrees: true), a move whose page is a descendant of another moved page is dropped so the ancestor carries its subtree; when preserveSubtrees is false, every move is applied in input order. If any move fails hierarchy validation, no page is moved.",
  request_body(content = inline(BatchMoveBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Moved page ids ({ movedIds, total })"),
    (status = 400, description = "Invalid input or hierarchy conflict; nothing was moved"),
    (status = 404, description = "Page or parent not found; nothing was moved"),
  )
)]
pub(crate) async fn batch_move(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (moves, preserve_subtrees) = match (|| -> Result<(Vec<BatchMovePageInput>, bool), String> {
    let obj = body_object(&body)?;
    let items = array_field(obj, "moves", 1, MAX_BATCH_MOVE_PAGES)?;
    let preserve_subtrees = opt_bool(obj, "preserveSubtrees")?.unwrap_or(true);
    let mut moves = Vec::with_capacity(items.len());
    for item in items {
      let item_obj = body_object(item)?;
      let (new_parent_id, new_position) = parse_move_fields(item_obj)?;
      let id = match item_obj.get("id") {
        Some(value) => uuid_string(value)?,
        None => {
          return Err(format!(
            "Invalid input: expected string, received {}",
            received(None)
          ))
        }
      };
      moves.push(BatchMovePageInput {
        id,
        new_parent_id,
        new_position,
      });
    }
    Ok((moves, preserve_subtrees))
  })() {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::move_pages_with_options(&state.db, &moves, preserve_subtrees).await {
    Ok(moved_ids) => {
      let total = moved_ids.len();
      Json(json!({"movedIds": moved_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/batch-restore` (`pages.ts:313-345`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-restore",
  operation_id = "postApiPagesBatchRestore",
  tags = ["ai-safe"],
  summary = "Restore several trashed pages",
  description = "Restores multiple pages from the trash in one transaction, shallowest-first, so a restored parent is living again before its restored children land under it. Unknown and not-trashed ids are skipped; skipped ids are those absent from restoredIds.",
  request_body(content = inline(BatchRestoreBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Restored page ids ({ restoredIds, total })"),
    (status = 400, description = "Invalid input; nothing was restored"),
    (status = 410, description = "A pre-delete snapshot has expired; nothing was restored"),
  )
)]
pub(crate) async fn batch_restore(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let ids = match parse_id_list(&body, MAX_BATCH_RESTORE_PAGES) {
    Ok(ids) => ids,
    Err(message) => return validation_error(&message),
  };
  match service::restore_pages(&state.db, &ids, None).await {
    Ok(restored_ids) => {
      let total = restored_ids.len();
      Json(json!({"restoredIds": restored_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}
