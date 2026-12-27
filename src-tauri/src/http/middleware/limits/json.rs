//! The JSON reader itself: media-type gate, declared and streamed byte
//! ceilings, then parse (`read-json.ts:17-87`).

use crate::core::config::MAX_SCHEDULE_JSON_BODY_BYTES;
use crate::core::error::{json_error, ApiErrorCode};
use axum::{
  body::Body,
  extract::Request,
  http::{header, StatusCode},
  response::{IntoResponse, Response},
};
use serde_json::Value;

use super::length::declared_content_length;
use super::JsonBodyResult;

/// Typed JSON-body refusal carrying HTTP status, stable [`ApiErrorCode`], and
/// human-readable message so callers (such as `restore_preflight`) can wrap it
/// without serializing and re-parsing an HTTP response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonBodyError {
  pub status: StatusCode,
  pub code: ApiErrorCode,
  pub message: &'static str,
}

impl JsonBodyError {
  const fn new(status: StatusCode, code: ApiErrorCode, message: &'static str) -> Self {
    Self {
      status,
      code,
      message,
    }
  }
}

impl IntoResponse for JsonBodyError {
  fn into_response(self) -> Response {
    json_error(self.status, self.code, self.message)
  }
}

/// True when the request declares a JSON media type
/// (`declaresJson`, `read-json.ts:17-21`): parameters are not part of
/// the type, matching is case-insensitive, `+json` suffix accepted.
pub fn declares_json(content_type: Option<&str>) -> bool {
  let Some(content_type) = content_type else {
    return false;
  };
  let essence = content_type
    .split(';')
    .next()
    .unwrap_or("")
    .trim()
    .to_lowercase();
  essence == "application/json" || essence.ends_with("+json")
}

/// Reads a JSON request body under an enforced byte ceiling, returning a typed
/// [`JsonBodyError`] on refusal.
pub async fn read_json_with_limit_typed(
  req: Request<Body>,
  max_bytes: usize,
) -> Result<Value, JsonBodyError> {
  let content_type = req
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok());
  if !declares_json(content_type) {
    return Err(JsonBodyError::new(
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      ApiErrorCode::UnsupportedMediaType,
      "Content-Type must be application/json",
    ));
  }

  // Cheap refusal first: a declared length over the ceiling never
  // reads the body.
  if let Some(declared) = req
    .headers()
    .get(header::CONTENT_LENGTH)
    .and_then(|v| v.to_str().ok())
    .and_then(declared_content_length)
  {
    if declared > max_bytes as f64 {
      return Err(JsonBodyError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ApiErrorCode::PayloadTooLarge,
        "Request body too large",
      ));
    }
  }

  // Streamed ceiling: `axum::body::to_bytes` fails as soon as more than
  // `max_bytes` arrive (or on a truncated/errored stream), answering 413
  // rather than buffering unboundedly or silently parsing a partial body.
  let bytes = axum::body::to_bytes(req.into_body(), max_bytes)
    .await
    .map_err(|_| {
      JsonBodyError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ApiErrorCode::PayloadTooLarge,
        "Request body too large",
      )
    })?;
  if bytes.is_empty() {
    return Err(JsonBodyError::new(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "Empty request body",
    ));
  }
  decode_json_lossy(&bytes).map_err(|_| {
    JsonBodyError::new(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "Invalid JSON",
    )
  })
}

/// Reads a JSON body with the shared default ceiling, returning a typed
/// [`JsonBodyError`] on refusal.
pub async fn read_json_typed(req: Request<Body>) -> Result<Value, JsonBodyError> {
  read_json_with_limit_typed(req, MAX_SCHEDULE_JSON_BODY_BYTES).await
}

/// Reads a JSON request body under an enforced byte ceiling
/// (`readJson`, `read-json.ts:59-87`). `max_bytes` defaults to the
/// schedule ceiling at call sites that pass
/// [`MAX_SCHEDULE_JSON_BODY_BYTES`]; page routes pass
/// `MAX_PAGE_JSON_BODY_BYTES` (both defined once in `core/config.rs`).
// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub async fn read_json_with_limit(req: Request<Body>, max_bytes: usize) -> JsonBodyResult {
  read_json_with_limit_typed(req, max_bytes)
    .await
    .map_err(IntoResponse::into_response)
}

/// Decodes JSON bytes using UTF-8 replacement semantics (matching Bun's
/// `c.req.text()` `TextDecoder`). Valid UTF-8 parses straight out of `bytes`;
/// only invalid UTF-8 allocates a lossy `String`.
pub(crate) fn decode_json_lossy(bytes: &[u8]) -> Result<Value, serde_json::Error> {
  match std::str::from_utf8(bytes) {
    Ok(_) => serde_json::from_slice::<Value>(bytes),
    Err(_) => serde_json::from_str::<Value>(&String::from_utf8_lossy(bytes)),
  }
}

/// Reads a JSON body with the shared default ceiling
/// (`MAX_SCHEDULE_JSON_BODY_BYTES`, `read-json.ts:61`).
// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub async fn read_json(req: Request<Body>) -> JsonBodyResult {
  read_json_with_limit(req, MAX_SCHEDULE_JSON_BODY_BYTES).await
}
