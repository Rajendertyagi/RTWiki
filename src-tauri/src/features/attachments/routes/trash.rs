//! Undocumented (mounted, never annotated) handlers: trash list and
//! mutations, inline view, and the page attachment list.

use super::helpers::{attachment_error_response, not_found};
use super::read::serve_bytes;
use crate::core::error::{json_error, json_error_with_code, ApiErrorCode};
use crate::core::state::AppState;
use crate::features::attachments::models::{
  is_servable_document, AttachmentKind, DOCUMENT_VIEW_CONTENT_SECURITY_POLICY,
};
use crate::features::attachments::service;
use crate::http::query::query_first;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::{HeaderMap, Method, StatusCode},
  response::{IntoResponse, Response},
  Json,
};
use serde_json::json;
use std::sync::Arc;

/// `GET /api/pages/{id}/attachments` (`pages.ts:384-412`): the living
/// attachments a page references, in reference order. Registered in
/// the pages router; the handler lives here with the slice that owns
/// the read.
#[utoipa::path(
  get,
  path = "/api/pages/{id}/attachments",
  operation_id = "getApiPagesByIdAttachments",
  tags = ["ai-safe"],
  summary = "List the attachments a page references",
  description = "Returns metadata for living attachments referenced by the page content.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Attachment list"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn list_page_attachments(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_page_attachments(&state.db, &id).await {
    Ok(Some(attachments)) => {
      let total = attachments.len();
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Page not found",
    ),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `GET /api/attachments/trash` (`attachment-routes.ts:353-360`): the
/// trash contains ONLY soft-deleted rows. Registered before `/{id}` so
/// the literal `trash` cannot be swallowed as an attachment id.
pub(crate) async fn list_trash(State(state): State<Arc<AppState>>) -> Response {
  match service::list_trashed(&state.db).await {
    Ok(records) => {
      let total = records.len();
      let attachments: Vec<serde_json::Value> =
        records.iter().map(service::to_response_value).collect();
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `GET /api/attachments/{id}/view` (`attachment-routes.ts:434-482`):
/// serve a document inline. Only a document may be rendered (400
/// otherwise); signature-less and legacy-Office documents are refused
/// with 404 even though their bytes download.
pub(crate) async fn view_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  method: Method,
  headers: HeaderMap,
) -> Response {
  match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => {
      if download.record.kind != AttachmentKind::Document {
        return json_error(
          StatusCode::BAD_REQUEST,
          ApiErrorCode::InvalidRequest,
          "Not a document",
        );
      }
      if !is_servable_document(&download.record.mime_type) {
        return not_found();
      }
      if download.blob_len.is_none() {
        return not_found();
      }
      serve_bytes(
        state.db.clone(),
        download,
        "inline",
        DOCUMENT_VIEW_CONTENT_SECURITY_POLICY,
        &state.logger,
        &method,
        &headers,
      )
    }
    Ok(None) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `DELETE /api/attachments/{id}` (`attachment-routes.ts:631-658`):
/// soft delete — bytes and metadata stay; only `deleted_at` changes.
pub(crate) async fn soft_delete_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::soft_delete_attachment(&state.db, &id).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `POST /api/attachments/{id}/restore` (`attachment-routes.ts:661-687`).
pub(crate) async fn restore_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::restore_attachment(&state.db, &id).await {
    Ok(Some(record)) => {
      Json(json!({"attachment": service::to_response_value(&record)})).into_response()
    }
    Ok(None) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}

/// `DELETE /api/attachments/{id}/permanent?confirm=permanent`
/// (`attachment-routes.ts:694-717`): irreversible purge. The query
/// parameter is a deliberate speed bump checked before the lookup, as
/// in Bun.
pub(crate) async fn permanent_delete_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  if query_first(req.uri().query(), "confirm").as_deref() != Some("permanent") {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Confirmation required",
      ApiErrorCode::ConfirmationRequired,
    );
  }
  match service::permanent_delete_attachment(&state.db, &id).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => not_found(),
    Err(err) => attachment_error_response(&err, &state.logger),
  }
}
