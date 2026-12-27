//! Diagnostics body reader (Bun order; see the module docs).

use super::rate_limit::RateLimiter;
use crate::core::error::{json_error, ApiErrorCode};
use crate::http::middleware::limits::{declared_content_length, decode_json_lossy};
use crate::http::middleware::origin::is_same_origin;
use axum::{
  body::Body,
  extract::Request,
  http::{header, StatusCode},
  response::Response,
};
use serde_json::Value;

// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub(super) async fn read_diagnostics_body(
  req: Request<Body>,
  max_bytes: usize,
  limiter: &RateLimiter,
  too_many_message: &str,
) -> Result<Value, Response> {
  if !is_same_origin(&req) {
    return Err(json_error(
      StatusCode::FORBIDDEN,
      ApiErrorCode::Forbidden,
      "Forbidden",
    ));
  }
  // Exact parity with Bun's `contentType?.includes('application/json')`
  // (`client-errors.ts:71`): the check is case-sensitive, so
  // `Application/JSON` is refused exactly as in Bun. Do not lowercase.
  let content_type = req
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("");
  if !content_type.contains("application/json") {
    return Err(json_error(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "Expected application/json",
    ));
  }
  if let Some(declared) = req
    .headers()
    .get(header::CONTENT_LENGTH)
    .and_then(|v| v.to_str().ok())
    .and_then(declared_content_length)
  {
    if declared > max_bytes as f64 {
      return Err(json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        ApiErrorCode::PayloadTooLarge,
        "Payload too large",
      ));
    }
  }
  // Enforce rate limit after cheap origin/header/declared-size checks,
  // before buffering up to `max_bytes` of request body.
  if !limiter.allow() {
    return Err(json_error(
      StatusCode::TOO_MANY_REQUESTS,
      ApiErrorCode::RateLimited,
      too_many_message,
    ));
  }
  let bytes = match axum::body::to_bytes(req.into_body(), max_bytes).await {
    Ok(bytes) => bytes,
    Err(_) => {
      return Err(json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        ApiErrorCode::PayloadTooLarge,
        "Payload too large",
      ));
    }
  };
  // Shared lossy UTF-8 JSON decode (`decode_json_lossy`); empty bodies fail
  // JSON parse and answer `Invalid JSON` here (unlike `read_json_with_limit`).
  match decode_json_lossy(&bytes) {
    Ok(value) => Ok(value),
    Err(_) => Err(json_error(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "Invalid JSON",
    )),
  }
}

/// Wrong-method fallback for the diagnostics roots: Bun answers
/// every non-POST method on `/` with 405 (`client-errors.ts:116-119`,
/// `client-debug-events.ts:115-118`).
pub(super) async fn method_not_allowed() -> Response {
  json_error(
    StatusCode::METHOD_NOT_ALLOWED,
    ApiErrorCode::MethodNotAllowed,
    "Method not allowed",
  )
}
