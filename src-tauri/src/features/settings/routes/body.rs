//! Body reading and refusal helpers shared by the settings handlers.

use super::MAX_SETTINGS_BODY_BYTES;
pub(super) use crate::core::error::method_not_found;
use crate::core::error::{json_error, ApiErrorCode};
use crate::http::middleware::read_json_with_limit;
use axum::{body::Body, extract::Request, http::StatusCode, response::Response};
use serde_json::{Map, Value};

pub(super) fn validation_error(message: &str) -> Response {
  json_error(
    StatusCode::BAD_REQUEST,
    ApiErrorCode::InvalidRequest,
    message,
  )
}

// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub(super) async fn read_settings_body(req: Request<Body>) -> Result<Value, Response> {
  read_json_with_limit(req, MAX_SETTINGS_BODY_BYTES).await
}

/// The request body as an object, or Bun's `Invalid JSON` refusal
/// (`routes/settings.ts:84-86` and siblings): a parsed non-object is
/// still a 400 with that message.
// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub(super) fn body_object(body: &Value) -> Result<&Map<String, Value>, Response> {
  body
    .as_object()
    .ok_or_else(|| validation_error("Invalid JSON"))
}
