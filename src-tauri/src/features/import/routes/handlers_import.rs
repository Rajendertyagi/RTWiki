//! Import handlers: the single-file import plus the preview/confirm flow.

use super::fields::{
  expected_json_int, expected_json_string, page_type_enum_error, parse_items, parse_source,
  resolve_options, validate_import_fields, FieldValuePolicy, ImportItemFields, DEFAULT_SOURCE_TEXT,
};
use super::multipart::{
  import_multipart_error_response, read_multipart_with_limit, MultipartPolicy,
};
use super::response::{
  attachment_json, deps_for, failure_response, ingest_input, log_import_failure, page_json,
  provenance_json, warnings_json, ImportMultipartForm,
};
use crate::core::config;
use crate::core::error::json_error_with_code;
use crate::core::logging::SharedLogger;
use crate::core::state::AppState;
use crate::features::import::models::{ImportIntent, IngestFileInput, PreparedImport};
use crate::features::import::pipeline::{self, CommitError};
use crate::features::pages::diagrams::parse_rich_content;
use crate::features::pages::models::{is_schema_uuid, Page, PageType};
use crate::features::pages::routes::{check_title, enum_error, received};
use crate::http::read_json_with_limit;
use axum::{
  extract::{Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// `POST /api/import` (ai-safe, `postApiImport`): full ingest of one file.
#[utoipa::path(
    post,
    path = "/api/import",
    operation_id = "postApiImport",
    tags = ["ai-safe"],
    summary = "Import a file into a page",
    description = "Runs the one shared ingest pipeline: page, attachment and provenance in one transaction.",
    request_body(content = inline(ImportMultipartForm), content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Imported page and attachment"),
        (status = 415, description = "Unsupported file"),
    )
)]
pub(crate) async fn import_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
  let form = match read_multipart_with_limit(
    req,
    config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
    MultipartPolicy::RequireMultipart,
  )
  .await
  {
    Ok(form) => form,
    Err(err) => return import_multipart_error_response(err),
  };

  let Some(file) = form.last_file("file") else {
    return json_error_with_code(StatusCode::BAD_REQUEST, "No file was provided.", "no_file");
  };
  let fields = match validate_import_fields(&form, FieldValuePolicy::Last) {
    Ok(fields) => fields,
    Err(message) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
  };
  let items = match parse_items(fields.items.as_deref()) {
    Ok(items) => items,
    Err(message) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
  };
  let options = resolve_options(&fields, items.first());

  if let Err((message, code)) =
    parse_source(fields.source.as_deref().unwrap_or(DEFAULT_SOURCE_TEXT))
  {
    return json_error_with_code(StatusCode::BAD_REQUEST, &message, code);
  }

  let input = ingest_input(
    file,
    &options,
    fields.parent_id.clone(),
    fields.icon,
    fields.color,
  );
  let deps = deps_for(&state);
  let committed = match pipeline::ingest_file(&state.db, input, &deps).await {
    Ok(committed) => committed,
    Err(CommitError::Refused(failure)) => return failure_response(&failure),
    Err(CommitError::Validation(message)) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
    Err(CommitError::Internal(err)) => {
      log_import_failure(&state, "import_request_failed", &err);
      return json_error_with_code(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The import could not be completed.",
        "internal",
      );
    }
  };

  // An `attach` import legitimately creates no page; only an explicit
  // page-creating intent treats a missing page id as an internal failure.
  if committed.page_id.is_none()
    && matches!(
      options.intent,
      Some(ImportIntent::Convert) | Some(ImportIntent::FileNote)
    )
  {
    return missing_page_invariant_response(&state.logger, &committed.attachment_id);
  }

  // Readback is diagnostic: the commit already succeeded, so a miss here
  // must not turn a successful import into a 500 that invites a duplicate.
  // The three records are read in ONE database job: each submit is a round
  // trip through the single worker, and they share one consistent snapshot.
  let page_id = committed.page_id.clone();
  let attachment_id = committed.attachment_id.clone();
  let (page, attachment, provenance) = state
    .db
    .submit(move |conn| {
      use crate::features::attachments::models::AttachmentVisibility;
      use crate::features::attachments::repo as attachments_repo;
      let page = page_id.as_deref().and_then(|id| {
        crate::features::pages::repo::get_page_core(conn, id)
          .ok()
          .flatten()
      });
      let attachment =
        attachments_repo::get_attachment_core(conn, &attachment_id, AttachmentVisibility::Living)
          .ok()
          .flatten();
      let provenance = page_id.as_deref().and_then(|id| {
        attachments_repo::get_import_source_by_page_core(conn, id)
          .ok()
          .flatten()
      });
      Ok::<_, crate::core::error::CoreError>((page, attachment, provenance))
    })
    .await
    .unwrap_or((None, None, None));
  // Diagnostics only: the commit already succeeded, so a miss is logged and
  // the ids are still answered (Bun's `import_readback_incomplete`).
  if attachment.is_none()
    || (committed.page_id.is_some() && (page.is_none() || provenance.is_none()))
  {
    state.logger.warn(
      "Import readback incomplete after commit",
      &[
        ("event", json!("import_readback_incomplete")),
        ("pageFound", json!(page.is_some())),
        ("attachmentFound", json!(attachment.is_some())),
        ("provenanceFound", json!(provenance.is_some())),
      ],
    );
  }

  let page_value = match (&page, &committed.page_id) {
    (Some(page), _) => page_json(page),
    (None, Some(id)) => json!({"id": id}),
    (None, None) => Value::Null,
  };
  let attachment_value = match &attachment {
    Some(record) => attachment_json(record),
    None => json!({
        "id": committed.attachment_id,
        "mimeType": committed.mime_type,
        "byteSize": committed.byte_size,
    }),
  };
  let provenance_value = match (&provenance, &committed.page_id) {
    (Some(record), _) => provenance_json(record),
    (None, Some(id)) => json!({
        "pageId": id,
        "attachmentId": committed.attachment_id,
        "sourceKind": "file",
        "originalName": file.file_name,
    }),
    (None, None) => Value::Null,
  };

  (
    StatusCode::CREATED,
    Json(json!({
        "page": page_value,
        "attachment": attachment_value,
        "provenance": provenance_value,
        "warnings": warnings_json(&committed.warnings),
    })),
  )
    .into_response()
}

/// The post-commit invariant: a page-creating import must have created its
/// page. A breach is a bug, not a client error; it is logged with the
/// committed ids (never content) and answered with Bun's body.
fn missing_page_invariant_response(logger: &SharedLogger, attachment_id: &str) -> Response {
  logger.error(
    "Import invariant failed after commit",
    &[
      ("event", json!("import_post_commit_invariant")),
      (
        "detail",
        json!("a page-creating import committed without a page id"),
      ),
      ("attachmentId", json!(attachment_id)),
    ],
  );
  json_error_with_code(
    StatusCode::INTERNAL_SERVER_ERROR,
    "The import did not create a page.",
    "internal",
  )
}

/// `POST /api/import/preview` (undocumented): runs the real detection and
/// conversion stage without opening the database, then holds the prepared
/// descriptors in the process-local store.
fn preview_page_json(prepared: &mut PreparedImport) -> Value {
  let mut page = serde_json::Map::new();
  page.insert(
    "title".to_string(),
    json!(prepared
      .page
      .as_ref()
      .map(|page| page.title.clone())
      .unwrap_or_else(|| prepared.attachment.original_name.clone())),
  );
  page.insert(
    "pageType".to_string(),
    json!(prepared
      .page
      .as_ref()
      .map(|page| page.page_type.as_str())
      .unwrap_or("markdown")),
  );
  page.insert("byteSize".to_string(), json!(prepared.byte_size));
  page.insert(
    "originalName".to_string(),
    json!(prepared.attachment.original_name),
  );
  page.insert("mimeType".to_string(), json!(prepared.mime_type));
  page.insert("warnings".to_string(), warnings_json(&prepared.warnings));
  page.insert(
    "intent".to_string(),
    json!(prepared
      .intent
      .unwrap_or(if prepared.page.is_none() {
        ImportIntent::Attach
      } else {
        ImportIntent::Convert
      })
      .as_str()),
  );
  page.insert(
    "targetType".to_string(),
    match &prepared.page {
      Some(page) => json!(page.page_type.as_str()),
      None => Value::Null,
    },
  );
  if let Some(detected) = &prepared.detected_format {
    page.insert("detectedFormat".to_string(), json!(detected));
  }
  // Taken, not cloned: the stored descriptor never needs the Markdown
  // (confirm does not read it), so the response owns it from here on.
  if let Some(markdown) = prepared.markdown.take() {
    if !markdown.is_empty() {
      page.insert("markdown".to_string(), json!(markdown));
    }
  }
  Value::Object(page)
}

pub(super) async fn preview_import(State(state): State<Arc<AppState>>, req: Request) -> Response {
  let form = match read_multipart_with_limit(
    req,
    config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
    MultipartPolicy::RequireMultipart,
  )
  .await
  {
    Ok(form) => form,
    Err(err) => return import_multipart_error_response(err),
  };

  let files = form.files("file");
  if files.is_empty() {
    return json_error_with_code(StatusCode::BAD_REQUEST, "No file was provided.", "no_file");
  }
  // Refused before anything is detected or converted: the store would
  // refuse the batch anyway, only after every file had been parsed.
  let max_files = state.preview_store.max_files_per_preview();
  if files.len() > max_files {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      &format!("A preview may contain at most {max_files} files."),
      "invalid_field",
    );
  }
  let fields = match validate_import_fields(&form, FieldValuePolicy::First) {
    Ok(fields) => fields,
    Err(message) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
  };
  let items = match parse_items(fields.items.as_deref()) {
    Ok(items) => items,
    Err(message) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
  };
  if let Err((message, code)) =
    parse_source(fields.source.as_deref().unwrap_or(DEFAULT_SOURCE_TEXT))
  {
    return json_error_with_code(StatusCode::BAD_REQUEST, &message, code);
  }

  let deps = deps_for(&state);
  let inputs: Vec<IngestFileInput> = files
    .iter()
    .enumerate()
    .map(|(index, file)| {
      let options = resolve_options(&fields, items.get(index));
      ingest_input(
        file,
        &options,
        fields.parent_id.clone(),
        fields.icon,
        fields.color,
      )
    })
    .collect();
  // Two preparations at a time, in submission order: the parser pool is the
  // real bound, and this stops one request from queueing every file at once.
  // A failure ends the stream and is answered exactly as before.
  let results: Vec<_> = futures_util::stream::iter(inputs)
    .map(|input| {
      let deps = &deps;
      async move { pipeline::prepare_import(&input, deps).await }
    })
    .buffered(2)
    .collect()
    .await;
  let mut prepareds: Vec<PreparedImport> = Vec::with_capacity(results.len());
  for result in results {
    match result {
      Ok(prepared) => prepareds.push(prepared),
      Err(failure) => return failure_response(&failure),
    }
  }

  // `preview_page_json` takes the Markdown out of each descriptor, so the
  // stored preview keeps only what confirm needs.
  let pages_value: Vec<Value> = prepareds.iter_mut().map(preview_page_json).collect();
  let Some(preview_id) = state.preview_store.store(prepareds) else {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      &format!("A preview may contain at most {max_files} files."),
      "invalid_field",
    );
  };
  (
    StatusCode::OK,
    Json(json!({
        "previewId": preview_id,
        "pages": pages_value,
    })),
  )
    .into_response()
}

/// `DELETE /api/import/preview/{id}` (undocumented): releases a cancelled
/// preview. Idempotent; unknown ids are a successful no-op.
pub(super) async fn discard_preview(
  State(state): State<Arc<AppState>>,
  axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
  let _ = state.preview_store.discard(&id);
  Json(json!({"ok": true})).into_response()
}

/// Reads every committed page in ONE database job (one round trip through the
/// single worker, one consistent snapshot instead of one job per page).
/// Returns them keyed by id; a page that cannot be read back (missing id,
/// query error) is simply absent, because the commit already succeeded and a
/// readback miss is diagnostic, never a reason to fail the request.
async fn read_committed_pages(
  db: &crate::core::db::DbWorker,
  page_ids: Vec<String>,
) -> HashMap<String, Page> {
  if page_ids.is_empty() {
    return HashMap::new();
  }
  db.submit(move |conn| {
    let mut found = HashMap::with_capacity(page_ids.len());
    for id in &page_ids {
      if let Ok(Some(page)) = crate::features::pages::repo::get_page_core(conn, id) {
        found.insert(id.clone(), page);
      }
    }
    Ok::<_, crate::core::error::CoreError>(found)
  })
  .await
  .unwrap_or_default()
}

/// `POST /api/import/confirm` (undocumented): consumes a preview and commits
/// every prepared item in ONE transaction.
pub(super) async fn confirm_import(State(state): State<Arc<AppState>>, req: Request) -> Response {
  let read = match read_json_with_limit(req, config::MAX_PAGE_JSON_BODY_BYTES).await {
    Ok(value) => value,
    Err(response) => return response,
  };
  let body = match read.as_object() {
    Some(object) => object,
    None => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        &format!(
          "Invalid input: expected object, received {}",
          received(Some(&read))
        ),
        "invalid_field",
      )
    }
  };

  // ConfirmImportSchema: previewId, parentId?, items? (declaration order).
  let preview_id = match body.get("previewId") {
    None => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        "Invalid input: expected string, received undefined",
        "invalid_field",
      )
    }
    Some(Value::String(text)) => {
      if !is_schema_uuid(text) {
        return json_error_with_code(StatusCode::BAD_REQUEST, "Invalid UUID", "invalid_field");
      }
      text.clone()
    }
    Some(other) => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        &format!(
          "Invalid input: expected string, received {}",
          received(Some(other))
        ),
        "invalid_field",
      )
    }
  };
  let mut parent_override: Option<Option<String>> = None;
  match body.get("parentId") {
    None => {}
    Some(Value::Null) => parent_override = Some(None),
    Some(Value::String(text)) => {
      if !is_schema_uuid(text) {
        return json_error_with_code(StatusCode::BAD_REQUEST, "Invalid UUID", "invalid_field");
      }
      parent_override = Some(Some(text.clone()));
    }
    Some(other) => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        &format!(
          "Invalid input: expected string, received {}",
          received(Some(other))
        ),
        "invalid_field",
      )
    }
  }
  let items: Vec<ImportItemFields> = match body.get("items") {
    None => Vec::new(),
    Some(Value::Array(values)) => {
      let mut parsed = Vec::with_capacity(values.len());
      for value in values {
        match parse_confirm_item(value) {
          Ok(item) => parsed.push(item),
          Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
          }
        }
      }
      parsed
    }
    Some(other) => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        &format!(
          "Invalid input: expected array, received {}",
          received(Some(other))
        ),
        "invalid_field",
      )
    }
  };

  // Consumed on read: a second confirm cannot duplicate the pages.
  let Some(prepareds) = state.preview_store.take(&preview_id) else {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "This preview has expired. Preview the file again.",
      "invalid_field",
    );
  };

  // Revalidate the server-produced descriptor against the same page schema
  // the create route uses before the transaction opens.
  let mut renamed: Vec<PreparedImport> = Vec::with_capacity(prepareds.len());
  for (index, prepared) in prepareds.into_iter().enumerate() {
    let item = items.get(index);
    if let Some(item) = item {
      if let Some(intent) = item.intent {
        if Some(intent) != prepared.intent {
          return json_error_with_code(
            StatusCode::BAD_REQUEST,
            "The import intent changed. Preview the file again.",
            "invalid_field",
          );
        }
      }
      if let Some(target) = item.target_type {
        if let Some(page) = &prepared.page {
          if target != page.page_type {
            return json_error_with_code(
              StatusCode::BAD_REQUEST,
              "The import target changed. Preview the file again.",
              "invalid_field",
            );
          }
        }
      }
    }
    let mut next = prepared;
    if let Some(title) = item.and_then(|item| item.title.clone()) {
      if next.page.is_some() {
        if let Err(message) = check_title(&title) {
          return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field");
        }
        if let Some(page) = next.page.as_mut() {
          page.title = title;
        }
      }
    }
    if let Some(content) = item.and_then(|item| item.content.clone()) {
      if let Some(page) = next.page.as_mut() {
        if page.page_type == PageType::Rich {
          if let Err(error) = parse_rich_content(&content) {
            return json_error_with_code(StatusCode::BAD_REQUEST, &error, "invalid_field");
          }
          page.content = content;
        } else {
          return json_error_with_code(
            StatusCode::BAD_REQUEST,
            "Pre-converted content is only supported for Rich Note imports.",
            "invalid_field",
          );
        }
      }
    }
    if let Some(page) = &next.page {
      if page.page_type == PageType::Rich && parse_rich_content(&page.content).is_err() {
        return json_error_with_code(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "This file could not be converted to a Rich Note. Please try again or choose a different target type.",
                    "conversion_failed",
                );
      }
      if let Err(message) = check_title(&page.title) {
        return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field");
      }
      if let Some(parent) = &page.parent_id {
        if !is_schema_uuid(parent) {
          return json_error_with_code(StatusCode::BAD_REQUEST, "Invalid UUID", "invalid_field");
        }
      }
    }
    renamed.push(next);
  }

  let to_commit: Vec<PreparedImport> = match parent_override {
    None => renamed,
    Some(override_parent) => renamed
      .into_iter()
      .map(|mut prepared| {
        if let Some(page) = prepared.page.as_mut() {
          page.parent_id = override_parent.clone();
        }
        prepared
      })
      .collect(),
  };

  let committed = match pipeline::commit_prepared_imports(&state.db, to_commit).await {
    Ok(committed) => committed,
    Err(CommitError::Refused(failure)) => return failure_response(&failure),
    Err(CommitError::Validation(message)) => {
      return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
    }
    Err(CommitError::Internal(err)) => {
      log_import_failure(&state, "import_request_failed", &err);
      return json_error_with_code(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The import could not be completed.",
        "internal",
      );
    }
  };

  // Readback is diagnostic: the commit already succeeded, so a miss here
  // must not turn a successful confirm into a 500 that invites a duplicate.
  // Every page is read in ONE database job, and the response keeps commit
  // order by walking `committed` and looking each id up.
  let page_ids: Vec<String> = committed
    .iter()
    .filter_map(|item| item.page_id.clone())
    .collect();
  let pages_by_id = read_committed_pages(&state.db, page_ids).await;
  let mut pages: Vec<Value> = Vec::new();
  let mut warnings: Vec<Value> = Vec::new();
  for item in &committed {
    if let Some(page) = item.page_id.as_ref().and_then(|id| pages_by_id.get(id)) {
      pages.push(page_json(page));
    }
    if let Value::Array(entries) = warnings_json(&item.warnings) {
      warnings.extend(entries);
    }
  }
  (
    StatusCode::CREATED,
    Json(json!({"pages": pages, "warnings": warnings})),
  )
    .into_response()
}

/// One confirm-time item (`ImportItemFieldsSchema`).
fn parse_confirm_item(value: &Value) -> Result<ImportItemFields, String> {
  let Value::Object(object) = value else {
    return Err(format!(
      "Invalid input: expected object, received {}",
      received(Some(value))
    ));
  };
  let mut fields = ImportItemFields::default();
  if let Some(value) = object.get("title") {
    let title = expected_json_string(value)?;
    check_title(&title)?;
    fields.title = Some(title);
  }
  if let Some(value) = object.get("intent") {
    let text = expected_json_string(value)?;
    fields.intent = Some(
      ImportIntent::from_str_exact(&text)
        .ok_or_else(|| enum_error(&["convert", "attach", "file-note"]))?,
    );
  }
  if let Some(value) = object.get("targetType") {
    let text = expected_json_string(value)?;
    fields.target_type = Some(PageType::from_str_exact(&text).ok_or_else(page_type_enum_error)?);
  }
  if let Some(value) = object.get("targetPageId") {
    let text = expected_json_string(value)?;
    if !is_schema_uuid(&text) {
      return Err("Invalid UUID".to_string());
    }
    fields.target_page_id = Some(text);
  }
  if let Some(value) = object.get("expectedVersion") {
    fields.expected_version = Some(expected_json_int(value, 1)?);
  }
  if let Some(value) = object.get("content") {
    fields.content = Some(expected_json_string(value)?);
  }
  Ok(fields)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::{LogContext, Logger};
  use std::sync::{Arc, Mutex};

  /// Captures error events as `message|key=value …`.
  #[derive(Clone, Default)]
  struct CapturingLogger {
    events: Arc<Mutex<Vec<String>>>,
  }

  impl Logger for CapturingLogger {
    fn info(&self, _message: &str, _context: LogContext<'_>) {}
    fn warn(&self, _message: &str, _context: LogContext<'_>) {}
    fn error(&self, message: &str, context: LogContext<'_>) {
      let fields = context
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
      self
        .events
        .lock()
        .expect("log lock")
        .push(format!("error|{message}|{fields}"));
    }
  }

  /// The invariant is defensive: the commit builds `page_id` from the same
  /// descriptor the intent check reads, so no route input can breach it
  /// deterministically. The helper is therefore tested directly.
  #[tokio::test]
  async fn the_post_commit_invariant_logs_its_breach_and_keeps_the_public_body() {
    let logger = CapturingLogger::default();
    let shared: SharedLogger = Arc::new(logger.clone());

    let response = missing_page_invariant_response(&shared, "attachment-1");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
      .await
      .expect("collect");
    assert_eq!(
      serde_json::from_slice::<Value>(&bytes).expect("json"),
      json!({"error": "The import did not create a page.", "code": "internal"})
    );

    let events = logger.events.lock().expect("log lock").clone();
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(
      events[0].starts_with("error|Import invariant failed after commit|"),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("event=\"import_post_commit_invariant\""),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("attachmentId=\"attachment-1\""),
      "{}",
      events[0]
    );
  }

  /// The batched readback must behave exactly like the per-page loop it
  /// replaced: every found page, in the caller's order, and a missing id
  /// skipped rather than reported.
  #[tokio::test]
  async fn batched_readback_keeps_order_and_skips_missing_ids() {
    use crate::core::db::DbWorker;
    use crate::core::logging::create_console_logger;
    use crate::features::pages::models::CreatePageInput;
    use crate::features::pages::service;

    let dir = std::env::temp_dir().join(format!("rtwiki-import-readback-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    let worker = Arc::new(
      DbWorker::start_blocking(
        dir.join("rtwiki.sqlite"),
        dir.join("attachments"),
        create_console_logger(),
      )
      .expect("worker"),
    );
    let mut ids: Vec<String> = Vec::new();
    for title in ["first", "second", "third"] {
      let page = service::create_page(
        &worker,
        &CreatePageInput {
          title: title.to_string(),
          page_type: PageType::default(),
          content: String::new(),
          parent_id: None,
          icon: None,
          color: None,
          template_id: None,
          is_template: None,
          is_snippet: None,
        },
      )
      .await
      .expect("page created");
      ids.push(page.id);
    }

    let requested = vec![ids[2].clone(), "missing-page".to_string(), ids[0].clone()];
    let readback = read_committed_pages(&worker, requested.clone()).await;
    assert_eq!(readback.len(), 2, "the missing id is skipped");
    assert!(!readback.contains_key("missing-page"));
    let titles: Vec<&str> = requested
      .iter()
      .filter_map(|id| readback.get(id))
      .map(|page| page.title.as_str())
      .collect();
    assert_eq!(titles, vec!["third", "first"], "request order preserved");

    let _ = worker.close(std::time::Duration::from_secs(5)).await;
    let _ = std::fs::remove_dir_all(&dir);
  }
}
