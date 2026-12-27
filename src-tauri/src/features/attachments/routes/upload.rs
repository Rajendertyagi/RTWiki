//! Upload handler over the shared ingest pipeline, and the ingest-refusal
//! response mapping.

use super::helpers::{attachment_error_response, log_attachment_failure};
use crate::core::error::{internal_error_response, json_error, json_error_with_code, ApiErrorCode};
use crate::core::logging::Logger;
use crate::core::state::AppState;
use crate::features::attachments::service;
use crate::features::import::models::{
  IngestDependencies, IngestFailure, IngestFileInput, IngestRejectionReason,
};
use crate::features::import::pipeline::{self, CommitError};
use crate::features::import::routes::{
  read_multipart_with_limit, MultipartPolicy, MultipartReadError,
};
use axum::{
  body::Body,
  extract::{Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde_json::json;
use std::sync::Arc;

/// Documentation-only multipart schema for `POST /api/attachments`, matching
/// Bun's `MULTIPART_FILE_REQUEST_BODY` exactly.
struct AttachmentMultipartForm;
impl utoipa::PartialSchema for AttachmentMultipartForm {
  fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    crate::features::pages::routes::schema_from(json!({
      "type": "object",
      "properties": {
        "file": {
          "type": "string",
          "format": "binary",
          "description": "The file to upload."
        }
      },
      "required": ["file"]
    }))
  }
}
impl utoipa::ToSchema for AttachmentMultipartForm {}

/// The attachment-route answer for an ingest refusal
/// (`rejectIngest`, `attachment-routes.ts:748-769`): only reasons this route
/// has always had words for keep them; everything else is a safe generic 400.
fn reject_ingest(failure: &IngestFailure, logger: &dyn Logger) -> Response {
  // Bun keeps the operator's container-refusal log: ingest collapses the
  // detector's detail into a user-facing message, so the reason is the most
  // precise code available at this boundary.
  if failure.reason == IngestRejectionReason::ExtractFailed {
    logger.warn(
      "Document container refused",
      &[
        ("event", json!("document_refused")),
        ("code", json!(failure.reason.as_str())),
      ],
    );
  }
  let (status, message): (StatusCode, String) = match failure.reason {
    IngestRejectionReason::Empty => (StatusCode::BAD_REQUEST, "That file is empty".to_string()),
    IngestRejectionReason::UnsupportedType => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "That file type is not supported. Try an image, a PDF, or a Word, PowerPoint, Excel, OpenDocument or RTF file.".to_string(),
    ),
    IngestRejectionReason::SvgNotSupported => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "SVG images are not supported. Use a PNG, JPEG, GIF, WebP, AVIF or BMP file.".to_string(),
    ),
    IngestRejectionReason::TooManyPixels => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      format!(
        "Image is larger than the {} megapixel limit.",
        crate::core::config::PROVISIONAL_MAX_IMAGE_PIXELS / 1_000_000
      ),
    ),
    IngestRejectionReason::ExtractFailed => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "That document could not be opened. It may be damaged, or too large to read — try opening it and saving a fresh copy.".to_string(),
    ),
    IngestRejectionReason::LegacyOffice => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "Save as .docx, .xlsx or .pptx and try again.".to_string(),
    ),
    IngestRejectionReason::PasswordProtected => (
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "This file is password-protected. Remove the password and try again.".to_string(),
    ),
    _ => {
      logger.warn(
        "Attachment ingest rejected",
        &[
          ("event", json!("attachment_rejected")),
          ("code", json!(failure.reason.as_str())),
        ],
      );
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        "That file could not be added",
        ApiErrorCode::InvalidField,
      );
    }
  };
  logger.warn(
    "Attachment rejected",
    &[
      ("event", json!("attachment_rejected")),
      ("code", json!(failure.reason.as_str())),
    ],
  );
  let code = ApiErrorCode::from_wire(failure.reason.as_str()).unwrap_or(ApiErrorCode::InvalidField);
  json_error_with_code(status, &message, code)
}

/// `POST /api/attachments` (ai-safe upload, `attachment-routes.ts:228-300`):
/// the one shared ingest pipeline, attachment-only. The body limit (100 MiB)
/// applies before the multipart body is buffered.
#[utoipa::path(
  post,
  path = "/api/attachments",
  operation_id = "postApiAttachments",
  tags = ["ai-safe"],
  summary = "Upload an attachment",
  description = "Stores an image or document through the single shared ingest pipeline.",
  request_body(content = inline(AttachmentMultipartForm), content_type = "multipart/form-data"),
  responses(
    (status = 201, description = "Stored attachment"),
    (status = 415, description = "Unsupported file"),
  )
)]
pub(crate) async fn upload_attachment(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let form = match read_multipart_with_limit(
    req,
    crate::core::config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
    MultipartPolicy::ParseOnlyMultipart,
  )
  .await
  {
    Ok(form) => form,
    // The attachment route's onError body carries no code.
    Err(MultipartReadError::TooLarge) => {
      return json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        ApiErrorCode::PayloadTooLarge,
        "That file is too large",
      )
    }
    Err(MultipartReadError::WrongMediaType) => {
      return json_error(
        StatusCode::BAD_REQUEST,
        ApiErrorCode::InvalidRequest,
        "No file provided",
      )
    }
    Err(MultipartReadError::Malformed) => {
      // Bun's uncaught `formData()` throw: the multipart reader has no
      // finer reason than "boundary/headers unparseable".
      log_attachment_failure(
        &state.logger,
        "attachment_multipart_malformed",
        "the multipart body could not be parsed",
      );
      return internal_error_response();
    }
    // A body the client failed to send intact is a client error, not a 413.
    Err(MultipartReadError::BodyMalformed) => {
      return json_error(
        StatusCode::BAD_REQUEST,
        ApiErrorCode::InvalidRequest,
        "The request body could not be read.",
      )
    }
  };
  let Some(file) = form.last_file("file") else {
    return json_error(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "No file provided",
    );
  };
  if file.bytes.is_empty() {
    return reject_ingest(
      &IngestFailure::reject(IngestRejectionReason::Empty, 400, "That file is empty."),
      state.logger.as_ref(),
    );
  }

  let deps = IngestDependencies::new(state.parser_pool.clone());
  let input = IngestFileInput::attachment(
    file.bytes.clone(),
    file.content_type.clone(),
    file.file_name.clone(),
  );
  let committed = match pipeline::ingest_file(&state.db, input, &deps).await {
    Ok(committed) => committed,
    Err(CommitError::Refused(failure)) => return reject_ingest(&failure, state.logger.as_ref()),
    Err(CommitError::Validation(message)) => {
      return json_error_with_code(
        StatusCode::BAD_REQUEST,
        &message,
        ApiErrorCode::InvalidField,
      )
    }
    Err(CommitError::Internal(err)) => {
      log_attachment_failure(
        &state.logger,
        "attachment_commit_failed",
        &crate::core::error::error_detail(&err),
      );
      return json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        ApiErrorCode::InternalError,
        "Could not store the file",
      );
    }
  };

  if committed
    .warnings
    .iter()
    .any(|warning| warning.code == "document_size_warning")
  {
    state.logger.warn(
      "Large document accepted",
      &[
        ("event", json!("document_size_warning")),
        ("bytes", json!(committed.byte_size)),
      ],
    );
  }

  let record = match service::get_living(&state.db, &committed.attachment_id).await {
    Ok(Some(record)) => record,
    Ok(None) => {
      // The commit succeeded, so a missing living row is an invariant
      // breach, not a client error. The id is safe to log; no user content.
      log_attachment_failure(
        &state.logger,
        "attachment_readback_missing",
        &format!(
          "committed attachment {} is not readable as living",
          committed.attachment_id
        ),
      );
      return json_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        ApiErrorCode::InternalError,
        "Could not store the file",
      );
    }
    Err(err) => return attachment_error_response(&err, &state.logger),
  };
  let mut body = json!({ "attachment": service::to_response_value(&record) });
  if let Some(warning) = committed.warnings.first() {
    body["warning"] = json!({"code": warning.code, "message": warning.message});
  }
  (StatusCode::CREATED, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::logging::LogContext;
  use std::sync::Mutex;

  /// Captures the warn events Bun writes to the log, as (message, code).
  #[derive(Default)]
  struct RecordingLogger {
    lines: Mutex<Vec<(String, String)>>,
  }

  impl Logger for RecordingLogger {
    fn info(&self, _message: &str, _context: LogContext<'_>) {}
    fn warn(&self, message: &str, context: LogContext<'_>) {
      let mut lines = self.lines.lock().unwrap();
      for (key, value) in context {
        if *key == "code" {
          if let Some(code) = value.as_str() {
            lines.push((message.to_string(), code.to_string()));
          }
        }
      }
    }
    fn error(&self, _message: &str, _context: LogContext<'_>) {}
  }

  #[test]
  fn refusals_log_buns_attachment_events() {
    let logger = RecordingLogger::default();
    let response = reject_ingest(
      &IngestFailure::reject(IngestRejectionReason::ExtractFailed, 422, "x"),
      &logger,
    );
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
      *logger.lines.lock().unwrap(),
      vec![
        (
          "Document container refused".to_string(),
          "extract_failed".to_string()
        ),
        (
          "Attachment rejected".to_string(),
          "extract_failed".to_string()
        ),
      ]
    );

    let logger = RecordingLogger::default();
    let response = reject_ingest(
      &IngestFailure::reject(IngestRejectionReason::Empty, 400, "x"),
      &logger,
    );
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
      *logger.lines.lock().unwrap(),
      vec![("Attachment rejected".to_string(), "empty".to_string())]
    );

    // A reason the attachment route has no words for is the generic 400 and
    // Bun's other event name.
    let logger = RecordingLogger::default();
    let response = reject_ingest(
      &IngestFailure::reject(IngestRejectionReason::ConversionFailed, 422, "x"),
      &logger,
    );
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
      *logger.lines.lock().unwrap(),
      vec![(
        "Attachment ingest rejected".to_string(),
        "conversion_failed".to_string()
      )]
    );
  }
}
