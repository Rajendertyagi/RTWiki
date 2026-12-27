use super::*;

/// One diagram entry in Bun's wire shape (`diagram-extraction.ts`
/// `toEntry`): `blockId` is omitted entirely when the stored block
/// carries none, never serialised as `null`.
pub(super) fn diagram_entry_json(entry: &DiagramEntry) -> Value {
  let mut out = Map::new();
  out.insert("index".to_string(), json!(entry.index));
  if let Some(block_id) = &entry.block_id {
    out.insert("blockId".to_string(), Value::String(block_id.clone()));
  }
  out.insert(
    "language".to_string(),
    Value::String(entry.language.as_str().to_string()),
  );
  out.insert("source".to_string(), Value::String(entry.source.clone()));
  out.insert("truncated".to_string(), json!(entry.truncated));
  Value::Object(out)
}

/// `GET /api/pages/{id}/diagrams` (`pages.ts:420-449`): page-not-found
/// (404) before extraction; malformed stored content answers 422
/// rather than an empty list, so corruption stays visible.
#[utoipa::path(
  get,
  path = "/api/pages/{id}/diagrams",
  operation_id = "getApiPagesByIdDiagrams",
  tags = ["ai-safe"],
  summary = "List diagram sources on a page",
  description = "Returns diagram sources addressed by traversal index. Source only; nothing is rendered.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Diagram list"),
    (status = 404, description = "Not found"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn list_diagrams(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => {
      return json_error(
        StatusCode::NOT_FOUND,
        ApiErrorCode::NotFound,
        "Page not found",
      )
    }
    Err(err) => return page_error_response_with_logger(&err, &state.logger),
  };
  match extract_diagrams(&page.page_type, &page.content) {
    Ok(diagrams) => {
      let total = diagrams.len();
      let diagrams: Vec<Value> = diagrams.iter().map(diagram_entry_json).collect();
      Json(json!({"diagrams": diagrams, "total": total})).into_response()
    }
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `GET /api/pages/{id}/diagrams/{index}` (`pages.ts:451-488`):
/// page-not-found (404) wins over a malformed index (400), which
/// wins over malformed stored content (422), which wins over an
/// out-of-range index (404 "Diagram not found").
#[utoipa::path(
  get,
  path = "/api/pages/{id}/diagrams/{index}",
  operation_id = "getApiPagesByIdDiagramsByIndex",
  tags = ["ai-safe"],
  summary = "Read one diagram source by index",
  description = "Returns the diagram at the traversal index from the list endpoint.",
  params(
    ("id" = String, Path),
    ("index" = String, Path),
  ),
  responses(
    (status = 200, description = "Diagram"),
    (status = 400, description = "Invalid index"),
    (status = 404, description = "Not found"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn get_diagram(
  State(state): State<Arc<AppState>>,
  Path((id, index)): Path<(String, String)>,
) -> Response {
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => {
      return json_error(
        StatusCode::NOT_FOUND,
        ApiErrorCode::NotFound,
        "Page not found",
      )
    }
    Err(err) => return page_error_response_with_logger(&err, &state.logger),
  };
  let Some(index) = parse_diagram_index(&index) else {
    return validation_error("Diagram index must be a non-negative integer");
  };
  match extract_diagrams(&page.page_type, &page.content) {
    Ok(diagrams) => match diagrams.get(index) {
      Some(diagram) => Json(json!({"diagram": diagram_entry_json(diagram)})).into_response(),
      None => json_error(
        StatusCode::NOT_FOUND,
        ApiErrorCode::NotFound,
        "Diagram not found",
      ),
    },
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

/// `PATCH /api/pages/{id}/diagrams/{index}` (`pages.ts:498-565`).
/// Precedence mirrors Bun's middleware order exactly: the JSON guard
/// and the Zod validator run before the handler, so a media-type,
/// size or body failure answers before the page is even looked up;
/// inside the handler a missing page (404) wins over a malformed
/// index (400), then malformed stored content (422) / out-of-range
/// index (404), then the shared update path's CAS (409). The edit
/// composes exactly as Bun's handler does — pure content surgery,
/// then the normal page update — so revision capture and search
/// reindex are the shared ones.
#[utoipa::path(
  patch,
  path = "/api/pages/{id}/diagrams/{index}",
  operation_id = "patchApiPagesByIdDiagramsByIndex",
  tags = ["ai-safe"],
  summary = "Update one diagram source by index",
  description = "Rewrites the diagram source at the traversal index from the list endpoint. The version field is the optimistic-lock token from the same read.",
  params(
    ("id" = String, Path),
    ("index" = i64, Path, minimum = 0),
  ),
  request_body(content = inline(UpdateDiagramSourceBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Updated page"),
    (status = 400, description = "Invalid index or body"),
    (status = 404, description = "Not found"),
    (status = 409, description = "Version conflict"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn update_diagram(
  State(state): State<Arc<AppState>>,
  Path((id, index)): Path<(String, String)>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (version, source, language) = match parse_update_diagram_source(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => {
      return json_error(
        StatusCode::NOT_FOUND,
        ApiErrorCode::NotFound,
        "Page not found",
      )
    }
    Err(err) => return page_error_response_with_logger(&err, &state.logger),
  };
  let Some(index) = parse_diagram_index(&index) else {
    return validation_error("Diagram index must be a non-negative integer");
  };
  let new_content =
    match update_diagram_source(&page.page_type, &page.content, index, &source, language) {
      Ok(content) => content,
      Err(err) => return page_error_response_with_logger(&err, &state.logger),
    };
  let input = UpdatePageInput {
    title: None,
    content: Some(new_content),
    version,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  };
  match service::update_page(&state.db, &page.id, &input, None).await {
    Ok(Some(updated)) => Json(json!({"page": updated})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => page_error_response_with_logger(&err, &state.logger),
  }
}

// ---------------------------------------------------------------------------
// Handlers — undocumented operations (mounted, never annotated, so
// they stay out of `/openapi.json` and the AI manifest exactly as
// Bun's `generateSpecs` skip leaves them out)
// ---------------------------------------------------------------------------
