//! Markdown conversion handler: re-runs the conversion per request through
//! the same parser boundary the ingest path uses.

use super::helpers::{attachment_error_response, not_found};
use crate::core::error::{json_error, json_error_with_code, ApiErrorCode};
use crate::core::state::AppState;
use crate::documents::trait_api::{DocumentParseError, ExtractionWants, ParseLimits};
use crate::features::attachments::models::{
  accepted_document_format_for, is_legacy_office_mime_type, AttachmentKind,
};
use crate::features::attachments::service;
use crate::features::import::models::IngestDependencies;
use crate::features::import::pipeline;
use axum::{
  extract::{Path, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde_json::json;
use std::sync::Arc;

/// `GET /api/attachments/{id}/markdown` (ai-safe,
/// `attachment-routes.ts:516-624`): structured Markdown as JSON text, never
/// markup. Re-runs the conversion per request through the same parser
/// boundary the ingest path uses.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}/markdown",
  operation_id = "getApiAttachmentsByIdMarkdown",
  tags = ["ai-safe"],
  summary = "Convert an attachment to Markdown",
  description = "Returns JSON text (never markup) for any server-convertible document. Legacy Office files are not convertible.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Converted document"),
    (status = 404, description = "Not found"),
    (status = 413, description = "Attachment too large"),
    (status = 415, description = "Not a convertible document"),
    (status = 422, description = "Not convertible (legacy, empty, encrypted or failed)"),
    (status = 503, description = "Attachments unavailable"),
  )
)]
pub(crate) async fn get_attachment_markdown(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  // One DB job for the record and the stored size, then one for the bytes:
  // Bun reads the record, the size and the stream in one event-loop turn.
  let download = match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => download,
    Ok(None) => return not_found(),
    Err(err) => return attachment_error_response(&err, &state.logger),
  };
  let record = download.record;
  let blob_len = download.blob_len;
  let format = accepted_document_format_for(Some(&record.mime_type));
  if record.kind != AttachmentKind::Document {
    return json_error(
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      ApiErrorCode::UnsupportedMediaType,
      "Only documents can be converted",
    );
  }
  let legacy_body = || {
    (
      StatusCode::UNPROCESSABLE_ENTITY,
      Json(json!({
        "error": "Legacy Office files are view-only; save as a modern format to convert them.",
        "code": "legacy_view_only",
        "format": format.map(|format| format.ext),
      })),
    )
      .into_response()
  };
  if is_legacy_office_mime_type(Some(&record.mime_type)) {
    return legacy_body();
  }
  let Some(byte_size) = blob_len else {
    return json_error_with_code(
      StatusCode::UNPROCESSABLE_ENTITY,
      "The stored bytes are unavailable.",
      ApiErrorCode::BytesUnavailable,
    );
  };
  if byte_size as u64 > crate::core::config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES {
    return json_error(
      StatusCode::PAYLOAD_TOO_LARGE,
      ApiErrorCode::PayloadTooLarge,
      "This document is too large to convert.",
    );
  }
  let bytes = match service::get_bytes(&state.db, &record.id).await {
    Ok(Some(bytes)) if bytes.blob_len.is_some() => bytes.bytes,
    Ok(_) => {
      return json_error_with_code(
        StatusCode::UNPROCESSABLE_ENTITY,
        "The stored bytes are unavailable.",
        ApiErrorCode::BytesUnavailable,
      )
    }
    Err(err) => return attachment_error_response(&err, &state.logger),
  };

  let limits = ParseLimits::default();
  let detected =
    match crate::documents::detect::detect_document(&bytes, Some(&record.mime_type), &limits) {
      Ok(detected) => detected,
      Err(DocumentParseError::UnsupportedType) => {
        return json_error(
          StatusCode::UNSUPPORTED_MEDIA_TYPE,
          ApiErrorCode::UnsupportedMediaType,
          "This file is not a convertible document.",
        )
      }
      Err(DocumentParseError::LegacyOffice) => {
        return (
          StatusCode::UNPROCESSABLE_ENTITY,
          Json(json!({
            "error": "Legacy Office files are view-only.",
            "code": "legacy_view_only",
            "format": format.map(|format| format.ext),
          })),
        )
          .into_response();
      }
      Err(error) => {
        let reason = error.rejection_reason();
        let code = ApiErrorCode::from_wire(reason).unwrap_or(ApiErrorCode::ConversionFailed);
        return json_error_with_code(
          StatusCode::UNPROCESSABLE_ENTITY,
          &format!("The document could not be read ({reason})."),
          code,
        );
      }
    };

  let deps = IngestDependencies::new(state.parser_pool.clone());
  let mut images: Vec<String> = Vec::new();
  let mut warnings: Vec<serde_json::Value> = Vec::new();
  let markdown: String = match detected {
    crate::documents::detect::DetectedDocument::LegacyDocument { format } => {
      return (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({
          "error": "Legacy Office files are view-only.",
          "code": "legacy_view_only",
          "format": format.ext(),
        })),
      )
        .into_response()
    }
    crate::documents::detect::DetectedDocument::SignaturelessText {
      format, raw_text, ..
    } => {
      if format.ext() == "csv" {
        let (converted, converted_warnings) = pipeline::csv_to_markdown(&raw_text);
        warnings.extend(
          converted_warnings
            .iter()
            .map(|warning| json!({"code": warning.code, "message": warning.message})),
        );
        converted
      } else {
        raw_text
      }
    }
    crate::documents::detect::DetectedDocument::Container { format } => {
      // This route reports Markdown, image names and every warning, so it
      // wants the full extraction.
      let extracted =
        match pipeline::extract_through_worker(format, &bytes, ExtractionWants::ALL, &deps).await {
          Ok(extracted) => extracted,
          // Conversion refusal, exactly as Bun's `documentToMarkdown` failure
          // branch: the route answers one code and one message regardless of
          // the parser's internal reason (the ingest route is where the finer
          // refusal codes belong).
          Err(_) => {
            return json_error_with_code(
              StatusCode::UNPROCESSABLE_ENTITY,
              "This document could not be converted into editable content.",
              ApiErrorCode::ConversionFailed,
            )
          }
        };
      for warning in &extracted.warnings {
        warnings.push(json!({"code": warning.code, "message": warning.message}));
      }
      images = extracted
        .images
        .iter()
        .map(|image| image.name.clone())
        .collect();
      match extracted
        .markdown
        .as_deref()
        .filter(|markdown| !markdown.trim().is_empty())
      {
        Some(markdown) => markdown.to_string(),
        None => {
          return json_error_with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This document could not be converted into editable content.",
            ApiErrorCode::ConversionFailed,
          )
        }
      }
    }
  };

  let (sliced, truncated) =
    pipeline::slice_utf16_units(&markdown, crate::core::config::MAX_TEXT_SOURCE_CHARS);
  Json(json!({
    "markdown": sliced,
    "truncated": truncated,
    "images": images,
    "warnings": warnings,
  }))
  .into_response()
}
