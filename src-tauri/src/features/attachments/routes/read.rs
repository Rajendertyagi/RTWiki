//! Read handlers: the living list, byte serving for download, and extracted
//! text.

use super::helpers::{
  is_integer, js_number, not_found, query_first, DEFAULT_ATTACHMENT_LIMIT, MAX_ATTACHMENT_LIMIT,
  MIN_ATTACHMENT_LIMIT, MIN_ATTACHMENT_OFFSET,
};
use crate::core::error::{internal_error_response, json_error};
use crate::core::state::AppState;
use crate::features::attachments::models::{
  accepted_document_format_for, content_disposition, has_extracted_text, AttachmentKind,
  DOCUMENT_CONTENT_SECURITY_POLICY,
};
use crate::features::attachments::service::{self, AttachmentDownload};
use crate::http::with_document_csp;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::{header, HeaderValue, StatusCode},
  response::{IntoResponse, Response},
  Json,
};
use serde_json::json;
use std::sync::Arc;

/// `GET /api/attachments` (`attachment-routes.ts:309-347`): the living
/// list, metadata only, invalid windows refused rather than clamped.
#[utoipa::path(
  get,
  path = "/api/attachments",
  operation_id = "getApiAttachments",
  tags = ["ai-safe"],
  summary = "List living attachments",
  description = "Returns a bounded attachment list with metadata only. limit and offset control the window.",
  params(
    ("limit" = Option<i64>, Query),
    ("offset" = Option<i64>, Query),
  ),
  responses(
    (status = 200, description = "Attachment list"),
    (status = 400, description = "Invalid query"),
  )
)]
pub(crate) async fn list_attachments(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  let limit = match query_first(query.as_deref(), "limit") {
    None => DEFAULT_ATTACHMENT_LIMIT,
    Some(raw) => js_number(&raw),
  };
  let offset = match query_first(query.as_deref(), "offset") {
    None => MIN_ATTACHMENT_OFFSET,
    Some(raw) => js_number(&raw),
  };
  if !is_integer(limit)
    || limit < MIN_ATTACHMENT_LIMIT
    || limit > MAX_ATTACHMENT_LIMIT
    || !is_integer(offset)
    || offset < MIN_ATTACHMENT_OFFSET
  {
    return json_error(
      StatusCode::BAD_REQUEST,
      "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer",
    );
  }
  match service::list_living_page(&state.db, limit as i64, offset as i64).await {
    Ok((attachments, total)) => {
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Err(_) => internal_error_response(),
  }
}

/// Builds the byte-serving response shared by download and view
/// (`attachment-routes.ts:384-414,460-481`): stored mime, nosniff,
/// `private, no-cache`, quoted-id ETag, and a content length declared
/// from the blob's actual length. Documents additionally carry the
/// disposition and the per-response document CSP (promoted by the
/// outermost middleware, as Bun's `DOCUMENT_CSP_KEY` override is).
pub(super) fn serve_bytes(
  download: AttachmentDownload,
  disposition_kind: &str,
  csp: &str,
) -> Response {
  let record = &download.record;
  let blob_len = download.bytes.blob_len.expect("checked by caller");
  let mut response = Response::new(Body::from(download.bytes.bytes));
  let headers = response.headers_mut();
  let mime = HeaderValue::from_str(&record.mime_type)
    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
  headers.insert(header::CONTENT_TYPE, mime);
  headers.insert(
    header::X_CONTENT_TYPE_OPTIONS,
    HeaderValue::from_static("nosniff"),
  );
  headers.insert(
    header::CACHE_CONTROL,
    HeaderValue::from_static("private, no-cache"),
  );
  if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", record.id)) {
    headers.insert(header::ETAG, etag);
  }
  headers.insert(
    header::CONTENT_LENGTH,
    HeaderValue::from_str(&blob_len.max(0).to_string()).expect("digits are a valid header value"),
  );
  if record.kind == AttachmentKind::Document {
    let fallback_ext = accepted_document_format_for(Some(&record.mime_type))
      .map(|format| format.ext)
      .unwrap_or("bin");
    let disposition = content_disposition(
      disposition_kind,
      record.original_name.as_deref(),
      fallback_ext,
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
      headers.insert(header::CONTENT_DISPOSITION, value);
    }
    return with_document_csp(response, csp);
  }
  response
}

/// `GET /api/attachments/{id}` (`attachment-routes.ts:362-416`): forced
/// download for documents; images serve inline with no disposition.
/// A legacy NULL-data row (or a never-migrated `bytes_stored = 1` row
/// with NULL data) has no stream and answers 404, as Bun does.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}",
  operation_id = "getApiAttachmentsById",
  tags = ["ai-safe"],
  summary = "Download an attachment by id",
  description = "Returns the stored bytes. Documents are forced downloads with a blocking CSP.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Attachment bytes"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn download_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => {
      if download.bytes.blob_len.is_none() {
        return not_found();
      }
      serve_bytes(download, "attachment", DOCUMENT_CONTENT_SECURITY_POLICY)
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `GET /api/attachments/{id}/text` (`attachment-routes.ts:484-505`):
/// extracted text as JSON, never markup. The bytes are not consulted,
/// so a legacy NULL-data row still answers its extracted text.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}/text",
  operation_id = "getApiAttachmentsByIdText",
  tags = ["ai-safe"],
  summary = "Read an attachment’s extracted text",
  description = "Returns extracted text as JSON, never as markup.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Extracted text"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_attachment_text(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_living(&state.db, &id).await {
    Ok(Some(record)) => {
      let format = accepted_document_format_for(Some(&record.mime_type))
        .map(|format| serde_json::Value::String(format.ext.to_string()))
        .unwrap_or(serde_json::Value::Null);
      Json(json!({
        "text": record.extracted_text.clone().unwrap_or_default(),
        "kind": record.kind.as_str(),
        "format": format,
        "extracted": has_extracted_text(record.extracted_text.as_deref()),
      }))
      .into_response()
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}
