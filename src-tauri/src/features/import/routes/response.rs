//! Response helpers shared by the import handlers, plus the documentation
//! multipart schema for `POST /api/import`.

use super::fields::ResolvedImportOptions;
use super::multipart::MultipartFile;
use crate::core::error::{json_error_with_code, ApiErrorCode};
use crate::core::state::AppState;
use crate::features::attachments::models::{AttachmentRecord, ImportSourceRecord};
use crate::features::import::models::{
  ImportIntent, IngestDependencies, IngestFailure, IngestFileInput, IngestWarning,
};
use crate::features::pages::models::{NoteColor, NoteIcon, Page, PageError};
use axum::{http::StatusCode, response::Response};
use serde_json::{json, Value};

/// Logs an internal import failure through the injected logger. The route
/// keeps Bun's body (never the detail); the log gets the event and the most
/// specific message from the error's source chain.
pub(super) fn log_import_failure(state: &AppState, event: &str, err: &PageError) {
  state.logger.error(
    "import request failed",
    &[
      ("event", json!(event)),
      ("detail", json!(crate::core::error::error_detail(err))),
    ],
  );
}

pub(super) fn attachment_json(record: &AttachmentRecord) -> Value {
  json!({
      "id": record.id,
      "mimeType": record.mime_type,
      "byteSize": record.byte_size,
      "kind": record.kind.as_str(),
      "extractedText": record.extracted_text,
      "originalName": record.original_name,
      "checksum": record.checksum,
      "createdAt": record.created_at,
      "deletedAt": record.deleted_at,
  })
}

pub(super) fn provenance_json(record: &ImportSourceRecord) -> Value {
  json!({
      "id": record.id,
      "pageId": record.page_id,
      "attachmentId": record.attachment_id,
      "sourceKind": record.source_kind,
      "originalName": record.original_name,
      "byteSize": record.byte_size,
      "checksum": record.checksum,
      "mimeType": record.mime_type,
      "createdAt": record.created_at,
  })
}

pub(super) fn page_json(page: &Page) -> Value {
  serde_json::to_value(page).unwrap_or(Value::Null)
}

pub(super) fn warnings_json(warnings: &[IngestWarning]) -> Value {
  Value::Array(
    warnings
      .iter()
      .map(|warning| json!({"code": warning.code, "message": warning.message}))
      .collect(),
  )
}

pub(super) fn failure_response(failure: &IngestFailure) -> Response {
  let code = ApiErrorCode::from_wire(failure.reason.import_error_code())
    .unwrap_or(ApiErrorCode::InvalidField);
  json_error_with_code(
    StatusCode::from_u16(failure.status).unwrap_or(StatusCode::BAD_REQUEST),
    &failure.message,
    code,
  )
}

pub(super) fn deps_for(state: &AppState) -> IngestDependencies {
  IngestDependencies::new(state.parser_pool.clone())
}

pub(super) fn ingest_input(
  file: &MultipartFile,
  options: &ResolvedImportOptions,
  parent_id: Option<String>,
  icon: Option<NoteIcon>,
  color: Option<NoteColor>,
) -> IngestFileInput {
  IngestFileInput {
    source_kind: "file".to_string(),
    bytes: file.bytes.clone(),
    reported_type: file.content_type.clone(),
    original_name: file.file_name.clone(),
    title: options.title.clone(),
    parent_id,
    create_page: options.intent != Some(ImportIntent::Attach),
    intent: options.intent,
    target_type: options.target_type,
    icon,
    color,
    content: options.content.clone(),
    attach_to_page: options.attach_to_page.clone(),
    apply_routing_defaults: true,
  }
}

/// Documentation-only multipart schema for `POST /api/import`, matching Bun's
/// `MULTIPART_IMPORT_REQUEST_BODY` exactly (`src/server/openapi/index.ts:59-…`).
/// The handler reads the real multipart body; this type only feeds utoipa.
pub(super) struct ImportMultipartForm;
impl utoipa::PartialSchema for ImportMultipartForm {
  fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    crate::features::pages::routes::schema_from(json!({
        "type": "object",
        "properties": {
            "file": {
                "type": "string",
                "format": "binary",
                "description": "The file to upload."
            },
            "title": {
                "type": "string",
                "minLength": 1,
                "maxLength": 200,
                "description": "Optional page title; defaults to the file name."
            },
            "parentId": {
                "type": ["string", "null"],
                "format": "uuid",
                "description": "Optional living parent page id; omitted or null creates a root page."
            },
            "source": {
                "type": "string",
                "description": "Optional import source label."
            },
            "icon": {
                "type": ["string", "null"],
                "enum": ["note","book","star","heart","idea","question","warning","check","code","file","folder","calendar","link","photo","music","rocket"],
                "description": "Optional per-page icon for a converted page."
            },
            "color": {
                "type": ["string", "null"],
                "enum": ["gray","red","pink","grape","violet","blue","cyan","teal","green","lime","yellow","orange"],
                "description": "Optional per-page Mantine colour token for a converted page."
            }
        },
        "required": ["file"]
    }))
  }
}
impl utoipa::ToSchema for ImportMultipartForm {}
