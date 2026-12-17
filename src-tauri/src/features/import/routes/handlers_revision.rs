//! File Note revision handler: replaces a File Note's attachment in one
//! transaction.

use super::multipart::{
    import_multipart_error_response, read_multipart_with_limit, MultipartForm, MultipartPolicy,
};
use super::response::{attachment_json, deps_for, failure_response, page_json};
use crate::core::config;
use crate::core::error::json_error_with_code;
use crate::core::state::AppState;
use crate::features::attachments::routes::{is_integer, js_number};
use crate::features::attachments::service as attachments_service;
use crate::features::import::models::{ImportIntent, IngestFileInput, IngestRejectionReason};
use crate::features::import::pipeline::{self, CommitError};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use std::sync::Arc;

/// `POST /api/import/file-note-revision` (undocumented): replaces a File
/// Note's attachment in one transaction.
#[derive(Debug)]
struct FileNoteRevisionFields {
    page_id: String,
    expected_version: i64,
    display_name: String,
    detected_format: String,
}

fn validate_revision_fields(form: &MultipartForm) -> Result<FileNoteRevisionFields, String> {
    // FileNoteRevisionFieldsSchema: pageId, expectedVersion, displayName,
    // detectedFormat (declaration order).
    let page_id = match form.last_text("pageId") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    let expected_version = match form.last_text("expectedVersion") {
        None => return Err("Invalid input: expected number, received NaN".to_string()),
        Some(raw) => {
            let value = js_number(&raw);
            if value.is_nan() {
                return Err("Invalid input: expected number, received NaN".to_string());
            }
            if !is_integer(value) {
                return Err("Invalid input: expected int, received number".to_string());
            }
            if value <= 0.0 {
                return Err("Too small: expected number to be >0".to_string());
            }
            value as i64
        }
    };
    let display_name = match form.last_text("displayName") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    let detected_format = match form.last_text("detectedFormat") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    Ok(FileNoteRevisionFields {
        page_id,
        expected_version,
        display_name,
        detected_format,
    })
}

pub(crate) async fn file_note_revision(
    State(state): State<Arc<AppState>>,
    req: Request,
) -> Response {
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
    let fields = match validate_revision_fields(&form) {
        Ok(fields) => fields,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };

    let deps = deps_for(&state);
    let input = IngestFileInput {
        source_kind: "file".to_string(),
        bytes: file.bytes.clone(),
        reported_type: file.content_type.clone(),
        original_name: file.file_name.clone(),
        title: None,
        parent_id: None,
        create_page: false,
        intent: Some(ImportIntent::Attach),
        target_type: None,
        icon: None,
        color: None,
        content: None,
        attach_to_page: None,
        apply_routing_defaults: false,
    };
    let prepared = match pipeline::prepare_import(&input, &deps).await {
        Ok(prepared) => prepared,
        Err(failure) => return failure_response(&failure),
    };
    let prepared_mime = prepared.mime_type.clone();
    let prepared_size = prepared.byte_size;

    match pipeline::replace_file_note_attachment(
        &state.db,
        prepared,
        pipeline::FileNoteRevisionInput {
            page_id: fields.page_id,
            expected_version: fields.expected_version,
            display_name: fields.display_name,
            detected_format: fields.detected_format,
        },
    )
    .await
    {
        Ok((page, attachment_id)) => {
            let attachment = attachments_service::get_living(&state.db, &attachment_id)
                .await
                .ok()
                .flatten();
            let attachment_value = match &attachment {
                Some(record) => attachment_json(record),
                None => json!({
                    "id": attachment_id,
                    "mimeType": prepared_mime,
                    "byteSize": prepared_size,
                }),
            };
            (
                StatusCode::OK,
                Json(json!({
                    "page": page_json(&page),
                    "attachmentId": attachment_id,
                    "attachment": attachment_value,
                })),
            )
                .into_response()
        }
        Err(CommitError::Refused(failure)) => {
            // Revision refusals use their own code vocabulary
            // (not_found / version_conflict / invalid_field).
            let code = match failure.reason {
                IngestRejectionReason::VersionConflict => "version_conflict",
                IngestRejectionReason::ParentNotFound => "not_found",
                _ => "invalid_field",
            };
            json_error_with_code(
                StatusCode::from_u16(failure.status).unwrap_or(StatusCode::BAD_REQUEST),
                &failure.message,
                code,
            )
        }
        Err(CommitError::Validation(message)) => {
            json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
        Err(CommitError::Internal(_)) => json_error_with_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The revision could not be completed.",
            "internal",
        ),
    }
}
