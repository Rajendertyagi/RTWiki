//! Pagination constants, the wrong-method/not-found fallbacks and the one 500
//! answer for the slice's typed errors.

use crate::core::error::{internal_error_response, json_error, not_found_response, ApiErrorCode};
use crate::core::logging::SharedLogger;
use crate::features::attachments::models::AttachmentError;
use axum::{http::StatusCode, response::Response};
use serde_json::json;

/// Logs one attachment-route failure through the injected logger. The caller
/// keeps its exact public body; only the event and the detail reach the log.
pub(super) fn log_attachment_failure(logger: &SharedLogger, event: &str, detail: &str) {
  logger.error(
    "attachment request failed",
    &[("event", json!(event)), ("detail", json!(detail))],
  );
}

/// Bun's attachment routes catch nothing, so every service failure is the
/// generic 500 (`utils/shared.ts:53`). The typed detail (SQLite text, worker
/// state) goes to the injected logger, never to the body.
pub(super) fn attachment_error_response(err: &AttachmentError, logger: &SharedLogger) -> Response {
  log_attachment_failure(logger, "attachment_request_failed", &err.to_string());
  internal_error_response()
}

/// Pagination window (`attachment-routes.ts:326-327`).
pub(super) const DEFAULT_ATTACHMENT_LIMIT: f64 = 50.0;
pub(super) const MIN_ATTACHMENT_LIMIT: f64 = 1.0;
pub(super) const MAX_ATTACHMENT_LIMIT: f64 = 100.0;
pub(super) const MIN_ATTACHMENT_OFFSET: f64 = 0.0;

/// Wrong-method fallback: Bun has no 405 — an unmatched method+path
/// falls through to `app.notFound` (`app.ts:402`).
pub(super) async fn method_not_found() -> Response {
  not_found_response()
}

pub(super) fn not_found() -> Response {
  json_error(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, "Not found")
}
