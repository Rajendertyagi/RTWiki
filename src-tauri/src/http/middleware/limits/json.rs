//! The JSON reader itself: media-type gate, declared and streamed byte
//! ceilings, then parse (`read-json.ts:17-87`).

use crate::core::config::MAX_SCHEDULE_JSON_BODY_BYTES;
use crate::core::error::json_error;
use axum::{
  body::{Body, Bytes},
  extract::Request,
  http::{header, StatusCode},
};
use serde_json::Value;

use super::length::declared_content_length;
use super::JsonBodyResult;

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

/// Reads a JSON request body under an enforced byte ceiling
/// (`readJson`, `read-json.ts:59-87`). `max_bytes` defaults to the
/// schedule ceiling at call sites that pass
/// [`MAX_SCHEDULE_JSON_BODY_BYTES`]; page routes pass
/// `MAX_PAGE_JSON_BODY_BYTES` (both defined once in `core/config.rs`).
// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub async fn read_json_with_limit(
  req: Request<Body>,
  max_bytes: usize,
) -> JsonBodyResult {
  let content_type = req
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .map(str::to_string);
  if !declares_json(content_type.as_deref()) {
    return Err(json_error(
      StatusCode::UNSUPPORTED_MEDIA_TYPE,
      "Content-Type must be application/json",
    ));
  }

  // Cheap refusal first: a declared length over the ceiling never
  // reads the body. Bun parses with `Number(...)` and skips the
  // precheck when the result is not finite (`Number.isFinite`):
  // a non-numeric header is NaN and skipped, while JS forms such
  // as `1e3` or `0x10` count at their numeric value — mirrored by
  // [`declared_content_length`].
  if let Some(declared) = req
    .headers()
    .get(header::CONTENT_LENGTH)
    .and_then(|v| v.to_str().ok())
    .and_then(declared_content_length)
  {
    if declared > max_bytes as f64 {
      return Err(json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Request body too large",
      ));
    }
  }

  // Streamed ceiling: collect at most `max_bytes + 1` bytes.
  let bytes = collect_body_limited(req.into_body(), max_bytes).await;
  let bytes = match bytes {
    Ok(bytes) => bytes,
    Err(()) => {
      return Err(json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Request body too large",
      ));
    }
  };
  if bytes.is_empty() {
    return Err(json_error(StatusCode::BAD_REQUEST, "Empty request body"));
  }
  // Bun decodes the body as UTF-8 text (`c.req.text()`, a
  // TextDecoder with replacement semantics) and parses that text:
  // invalid UTF-8 becomes U+FFFD replacement characters, so invalid
  // bytes *inside* a JSON string still parse (with replacements),
  // while structurally invalid JSON still fails as `Invalid JSON`.
  // Valid UTF-8 parses straight out of the collected `Bytes` (no
  // second copy); only the invalid case builds the lossy String that
  // mirrors the TextDecoder outcome.
  let parsed = match std::str::from_utf8(&bytes) {
    Ok(_) => serde_json::from_slice::<Value>(&bytes),
    Err(_) => serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)),
  };
  match parsed {
    Ok(value) => Ok(value),
    Err(_) => Err(json_error(StatusCode::BAD_REQUEST, "Invalid JSON")),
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

/// Collects a body, failing as soon as more than `max_bytes` arrive.
/// A body-read error is reported as over-limit only when the ceiling
/// was crossed; otherwise it surfaces as an empty/invalid body at the
/// caller's parse step — Bun's `c.req.text()` rejection would reach
/// `onError` (500), which a truncated stream here approximates as
/// `Invalid JSON` via the partial bytes. Kept simple: any read error
/// before the ceiling returns the bytes read so far.
async fn collect_body_limited(body: Body, max_bytes: usize) -> Result<Bytes, ()> {
  // `to_bytes` with a limit refuses (without buffering past it) a body
  // larger than the ceiling — the same refusal Bun reaches by
  // measuring the decoded text, with bounded memory. A mid-stream
  // read failure also lands here; Bun's `c.req.text()` rejection
  // would reach `onError` (500), so a truncated stream is reported
  // as over-limit rather than parsed — a refusal either way, never
  // a silent partial parse. The `Bytes` is handed on without a
  // `to_vec()` copy; the parser reads it in place.
  axum::body::to_bytes(body, max_bytes).await.map_err(|_| ())
}
