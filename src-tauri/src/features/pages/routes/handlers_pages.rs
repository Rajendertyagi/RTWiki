use super::*;

/// `GET /api/pages` (`pages.ts:80-149`).
#[utoipa::path(
  get,
  path = "/api/pages",
  operation_id = "getApiPages",
  tags = ["ai-safe"],
  summary = "List pages, optionally filtered by a search substring",
  description = "Returns a bounded page list. Pass q to search page text; limit and offset control the window.",
  params(
    ("q" = Option<String>, Query),
    ("limit" = Option<i64>, Query),
    ("offset" = Option<i64>, Query),
    ("template" = Option<String>, Query),
    ("snippet" = Option<String>, Query),
  ),
  responses(
    (status = 200, description = "Page list"),
    (status = 400, description = "Invalid query"),
  )
)]
pub(crate) async fn list_pages(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let query = req.uri().query().map(str::to_string);
  // `c.req.query('q') || undefined`: an empty value is no search.
  let search = query_first(query.as_deref(), "q").filter(|value| !value.is_empty());
  if let Some(term) = &search {
    if utf16_len(term) > MAX_SEARCH_QUERY_LENGTH {
      return validation_error(&format!(
        "Search text is limited to {MAX_SEARCH_QUERY_LENGTH} characters. Shorten your search."
      ));
    }
  }
  let limit = match query_first(query.as_deref(), "limit") {
    None => DEFAULT_PAGE_LIMIT as f64,
    Some(raw) => js_number(&raw),
  };
  let offset = match query_first(query.as_deref(), "offset") {
    None => MIN_PAGE_OFFSET as f64,
    Some(raw) => js_number(&raw),
  };
  if !is_integer(limit)
    || limit < MIN_PAGE_LIMIT as f64
    || limit > MAX_PAGE_LIMIT as f64
    || !is_integer(offset)
    || offset < MIN_PAGE_OFFSET as f64
    || offset > MAX_SAFE_JS_INT as f64
  {
    return validation_error(&format!(
      "Invalid pagination: limit must be an integer from {MIN_PAGE_LIMIT} to {MAX_PAGE_LIMIT} and offset a non-negative integer"
    ));
  }
  let template_raw = query_first(query.as_deref(), "template");
  let snippet_raw = query_first(query.as_deref(), "snippet");
  if (template_raw.is_some() && template_raw.as_deref() != Some("true"))
    || (snippet_raw.is_some() && snippet_raw.as_deref() != Some("true"))
  {
    return validation_error("Invalid filter: template and snippet accept only 'true'");
  }
  let options = ListPagesOptions {
    search,
    limit: limit as i64,
    offset: offset as i64,
    template: template_raw.as_deref() == Some("true"),
    snippet: snippet_raw.as_deref() == Some("true"),
  };
  match service::list_pages(&state.db, &options).await {
    Ok(result) => Json(json!({"pages": result.pages, "total": result.total})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// Internal `GET /api/pages/tree`: complete living `PageSummary[]` + `total`
/// in one snapshot-consistent read. Deliberately omitted from `/openapi.json`
/// and `/api/ai/tools`.
pub(crate) async fn list_tree(State(state): State<Arc<AppState>>) -> Response {
  match service::list_tree_pages(&state.db).await {
    Ok(result) => Json(json!({"pages": result.pages, "total": result.total})).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages` (`pages.ts:151-190`).
#[utoipa::path(
  post,
  path = "/api/pages",
  operation_id = "postApiPages",
  tags = ["ai-safe"],
  summary = "Create a page",
  description = "Creates one page of any of the four canonical types. Content is validated against that type.",
  request_body(content = inline(CreatePageBody), content_type = "application/json"),
  responses(
    (status = 201, description = "Created page"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn create_page(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_create_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_page(&state.db, &input).await {
    Ok(page) => (StatusCode::CREATED, Json(json!({"page": page}))).into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `GET /api/pages/{id}` (`pages.ts:357-377`).
#[utoipa::path(
  get,
  path = "/api/pages/{id}",
  operation_id = "getApiPagesById",
  tags = ["ai-safe"],
  summary = "Get a page by id",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Page"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `PATCH /api/pages/{id}` (`pages.ts:628-690`).
#[utoipa::path(
  patch,
  path = "/api/pages/{id}",
  operation_id = "patchApiPagesById",
  tags = ["ai-safe"],
  summary = "Update a page title or content",
  description = "Updates an existing page. The version field is the optimistic-lock token.",
  params(("id" = String, Path)),
  request_body(content = inline(UpdatePageBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Updated page"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn update_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  // Presence rejections run before schema parsing, in Bun's order
  // (`pages.ts:649-666`): the shared schema would strip both keys.
  if let Some(obj) = body.as_object() {
    if obj.contains_key("pageType") {
      return validation_error("Page type conversion is not supported");
    }
    if obj.contains_key("parentId") {
      return validation_error("Use POST /api/pages/:id/move to change page hierarchy");
    }
  }
  let input = match parse_update_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_page(&state.db, &id, &input, None).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `DELETE /api/pages/{id}` (`pages.ts:855-879`).
#[utoipa::path(
  delete,
  path = "/api/pages/{id}",
  operation_id = "deleteApiPagesById",
  tags = ["ai-safe"],
  summary = "Move a page to the trash",
  description = "A reversible soft delete. The page and its recovery data are retained.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Moved to trash"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn delete_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::soft_delete_page(&state.db, &id, None).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/{id}/convert` (`pages.ts:695-739`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/convert",
  operation_id = "postApiPagesByIdConvert",
  tags = ["ai-safe"],
  summary = "Convert a page to another type",
  description = "Version-checked conversion. The expectedVersion field is the optimistic-lock token. Only explicitly implemented pairs are accepted; a lossy conversion returns a warning and keeps the original in revision history.",
  params(("id" = String, Path)),
  request_body(content = inline(ConvertPageBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Converted page, with an optional warning for lossy pairs"),
    (status = 400, description = "Invalid input or unavailable pair"),
    (status = 404, description = "Not found"),
    (status = 409, description = "Version conflict"),
  )
)]
pub(crate) async fn convert_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_convert_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::convert_page(&state.db, &id, &input).await {
    Ok(Some(result)) => {
      let mut out = Map::new();
      out.insert(
        "page".to_string(),
        serde_json::to_value(&result.page).unwrap_or(Value::Null),
      );
      if let Some(warning) = &result.warning {
        out.insert("warning".to_string(), Value::String(warning.clone()));
      }
      out.insert(
        "conversion".to_string(),
        json!({
          "from": result.conversion.from.as_str(),
          "to": result.conversion.to.as_str(),
          "lossy": result.conversion.lossy,
        }),
      );
      Json(Value::Object(out)).into_response()
    }
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/{id}/move` (`pages.ts:741-773`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/move",
  operation_id = "postApiPagesByIdMove",
  tags = ["ai-safe"],
  summary = "Move a page in the hierarchy",
  params(("id" = String, Path)),
  request_body(content = inline(PageMoveBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Move result"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn move_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (new_parent_id, new_position) = match (|| -> Result<(Option<String>, i64), String> {
    let obj = body_object(&body)?;
    parse_move_fields(obj)
  })() {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::move_page(&state.db, &id, new_parent_id.as_deref(), new_position).await {
    Ok(result) => Json(json!({
      "page": result.page,
      "originParentId": result.origin_parent_id,
      "originSiblings": result.origin_siblings.iter().map(|s| json!({"id": s.id, "position": s.position})).collect::<Vec<_>>(),
      "destinationParentId": result.destination_parent_id,
      "destinationSiblings": result.destination_siblings.iter().map(|s| json!({"id": s.id, "position": s.position})).collect::<Vec<_>>(),
    }))
    .into_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/{id}/duplicate` (`pages.ts:775-795`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/duplicate",
  operation_id = "postApiPagesByIdDuplicate",
  tags = ["ai-safe"],
  summary = "Duplicate a page",
  params(("id" = String, Path)),
  responses(
    (status = 201, description = "Duplicated page"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn duplicate_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::duplicate_page(&state.db, &id).await {
    Ok(Some(page)) => (StatusCode::CREATED, Json(json!({"page": page}))).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `POST /api/pages/{id}/restore` (`pages.ts:797-831`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/restore",
  operation_id = "postApiPagesByIdRestore",
  tags = ["ai-safe"],
  summary = "Restore a trashed page",
  description = "Returns a page from the trash, recovering its hierarchy, links and search text.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Restored page"),
    (status = 404, description = "Not found in trash"),
  )
)]
pub(crate) async fn restore_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::restore_page_from_latest_snapshot(&state.db, &id, None).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found in trash",
    ),
    // Bun's catch-all answers the generic 500 here: this route does
    // not map `RecoveryDataExpiredError` (only the revision-restore
    // and batch-restore routes do). Preserved, not "fixed".
    Err(PageError::RecoveryDataExpired) => internal_error_response(),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

// ---------------------------------------------------------------------------
// Handlers — diagram sources (ADR-057; annotated ai-safe operations)
// ---------------------------------------------------------------------------
