//! JSON body reader with media-type gate and byte ceiling (Phase 4
//! task 4) — port of `src/server/utils/read-json.ts`, the one shared
//! reader every JSON route family uses.
//!
//! Order is Bun's and load-bearing:
//! 1. media type first (`415`): a CORS-safelisted `text/plain` POST is
//!    dispatched with no preflight from any page; requiring
//!    `application/json` (or a `+json` suffix, parameters ignored)
//!    removes that free pass;
//! 2. `Content-Length` ceiling (`413`) before the body is read;
//! 3. streamed byte ceiling (`413`) — Bun reads the text then measures
//!    it; here the stream is abandoned as soon as the ceiling is
//!    exceeded, so an oversized body is never fully buffered (same
//!    observable refusal, bounded memory);
//! 4. empty body (`400`), then JSON parse (`400`).

use crate::core::config::MAX_SCHEDULE_JSON_BODY_BYTES;
use crate::core::error::json_error;
use axum::{
  body::Body,
  extract::Request,
  http::{header, StatusCode},
  response::Response,
};
use serde_json::Value;

/// A JSON body that was read and parsed, or the refusal response the
/// caller must return (`JsonBodyResult`, `read-json.ts:7`).
pub type JsonBodyResult = Result<Value, Response>;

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

/// JS `Number(header)` for the Content-Length precheck
/// (`read-json.ts:70-71`): returns the finite numeric value, or
/// `None` when JS would get NaN/Infinity (the precheck is then
/// skipped, exactly as Bun's `Number.isFinite` guard does).
/// Accepts the forms `Number()` accepts that a plain `usize`
/// parse rejects — exponent (`1e3`), fractional (`1.5`), and
/// radix-prefixed (`0x10`, `0b101`, `0o17`) — plus surrounding
/// whitespace and the empty string (`Number("") === 0`).
pub(crate) fn declared_content_length(raw: &str) -> Option<f64> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Some(0.0);
  }
  // Radix-prefixed forms: JS allows no sign on these (`Number("-0x10")`
  // is NaN), so only an unsigned `0x`/`0b`/`0o` prefix qualifies.
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2u32), ("0o", 8u32)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      if digits.is_empty() {
        return None;
      }
      return u64::from_str_radix(digits, radix).ok().map(|v| v as f64);
    }
  }
  // Decimal/exponent/fractional forms via f64; non-finite results
  // (`Infinity`, overflow to infinity) are skipped like Bun's guard.
  match trimmed.parse::<f64>() {
    Ok(value) if value.is_finite() => Some(value),
    _ => None,
  }
}

/// Reads a JSON request body under an enforced byte ceiling
/// (`readJson`, `read-json.ts:59-87`). `max_bytes` defaults to the
/// schedule ceiling at call sites that pass
/// [`MAX_SCHEDULE_JSON_BODY_BYTES`]; page routes pass
/// `MAX_PAGE_JSON_BODY_BYTES` (both defined once in `core/config.rs`).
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
  // `from_utf8_lossy` mirrors the TextDecoder outcome;
  // `from_slice` would wrongly refuse the in-string case.
  let text = String::from_utf8_lossy(&bytes);
  match serde_json::from_str::<Value>(&text) {
    Ok(value) => Ok(value),
    Err(_) => Err(json_error(StatusCode::BAD_REQUEST, "Invalid JSON")),
  }
}

/// Reads a JSON body with the shared default ceiling
/// (`MAX_SCHEDULE_JSON_BODY_BYTES`, `read-json.ts:61`).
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
async fn collect_body_limited(body: Body, max_bytes: usize) -> Result<Vec<u8>, ()> {
  // `to_bytes` with a limit refuses (without buffering past it) a body
  // larger than the ceiling — the same refusal Bun reaches by
  // measuring the decoded text, with bounded memory. A mid-stream
  // read failure also lands here; Bun's `c.req.text()` rejection
  // would reach `onError` (500), so a truncated stream is reported
  // as over-limit rather than parsed — a refusal either way, never
  // a silent partial parse.
  axum::body::to_bytes(body, max_bytes)
    .await
    .map(|bytes| bytes.to_vec())
    .map_err(|_| ())
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::Request as HttpRequest;

  fn request(content_type: Option<&str>, body: &'static str) -> Request<Body> {
    let mut builder = HttpRequest::builder().method("POST").uri("/echo");
    if let Some(ct) = content_type {
      builder = builder.header(header::CONTENT_TYPE, ct);
    }
    builder.body(Body::from(body)).expect("build request")
  }

  async fn status_of(result: JsonBodyResult) -> StatusCode {
    match result {
      Ok(_) => StatusCode::OK,
      Err(response) => response.status(),
    }
  }

  #[tokio::test]
  async fn media_type_gate() {
    assert_eq!(
      status_of(read_json_with_limit(request(Some("application/json"), "{}"), 1024).await).await,
      StatusCode::OK
    );
    assert_eq!(
      status_of(
        read_json_with_limit(request(Some("application/json;charset=utf-8"), "{}"), 1024).await
      )
      .await,
      StatusCode::OK
    );
    assert_eq!(
      status_of(
        read_json_with_limit(request(Some("application/vnd.api+json"), "{}"), 1024).await
      )
      .await,
      StatusCode::OK
    );
    assert_eq!(
      status_of(
        read_json_with_limit(request(Some("APPLICATION/JSON; Charset=UTF-8"), "{}"), 1024).await
      )
      .await,
      StatusCode::OK
    );
    for ct in ["text/plain", "application/x-www-form-urlencoded"] {
      assert_eq!(
        status_of(read_json_with_limit(request(Some(ct), "{}"), 1024).await).await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "{ct}"
      );
    }
    assert_eq!(
      status_of(read_json_with_limit(request(None, "{}"), 1024).await).await,
      StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
  }

  #[tokio::test]
  async fn media_type_reported_before_size() {
    let req = HttpRequest::builder()
      .method("POST")
      .uri("/echo")
      .header(header::CONTENT_TYPE, "text/plain")
      .header(header::CONTENT_LENGTH, "99999")
      .body(Body::from("x"))
      .expect("build request");
    assert_eq!(
      status_of(read_json_with_limit(req, 1024).await).await,
      StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
  }

  #[tokio::test]
  async fn empty_and_invalid_bodies() {
    assert_eq!(
      status_of(read_json_with_limit(request(Some("application/json"), ""), 1024).await).await,
      StatusCode::BAD_REQUEST
    );
    assert_eq!(
      status_of(read_json_with_limit(request(Some("application/json"), "{not json"), 1024).await)
        .await,
      StatusCode::BAD_REQUEST
    );
  }

  #[tokio::test]
  async fn byte_ceiling_enforced() {
    let big = "{\"a\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}";
    assert_eq!(
      status_of(read_json_with_limit(request(Some("application/json"), big), 16).await).await,
      StatusCode::PAYLOAD_TOO_LARGE
    );
    // Declared length over the ceiling refuses before reading.
    let req = HttpRequest::builder()
      .method("POST")
      .uri("/echo")
      .header(header::CONTENT_TYPE, "application/json")
      .header(header::CONTENT_LENGTH, "99999")
      .body(Body::from("{}"))
      .expect("build request");
    assert_eq!(
      status_of(read_json_with_limit(req, 1024).await).await,
      StatusCode::PAYLOAD_TOO_LARGE
    );
  }

  #[tokio::test]
  async fn content_length_number_forms() {
    // JS `Number()` forms: `2e3` = 2000 and `0x10000` = 65536 both
    // exceed a 1024 ceiling and refuse before reading, even though
    // the actual body is tiny; `0x10` = 16 and `1e3` = 1000 pass
    // the precheck and the body parses.
    for (declared, expected) in [
      ("2e3", StatusCode::PAYLOAD_TOO_LARGE),
      ("0x10000", StatusCode::PAYLOAD_TOO_LARGE),
      ("0x10", StatusCode::OK),
      ("1e3", StatusCode::OK),
    ] {
      let req = HttpRequest::builder()
        .method("POST")
        .uri("/echo")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, declared)
        .body(Body::from("{}"))
        .expect("build request");
      assert_eq!(
        status_of(read_json_with_limit(req, 1024).await).await,
        expected,
        "Content-Length: {declared}"
      );
    }
  }

  #[tokio::test]
  async fn invalid_utf8_inside_string_parses_with_replacement() {
    // Bun's `c.req.text()` TextDecoder replaces invalid bytes with
    // U+FFFD; inside a JSON string that still parses. Structurally
    // invalid bytes still answer 400 Invalid JSON.
    let mut body = b"{\"a\":\"".to_vec();
    body.push(0xFF);
    body.extend_from_slice(b"\"}");
    let req = HttpRequest::builder()
      .method("POST")
      .uri("/echo")
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(body))
      .expect("build request");
    let value = read_json_with_limit(req, 1024)
      .await
      .expect("in-string invalid UTF-8 must parse with replacement");
    assert_eq!(value, serde_json::json!({"a": "\u{FFFD}"}));

    let req = HttpRequest::builder()
      .method("POST")
      .uri("/echo")
      .header(header::CONTENT_TYPE, "application/json")
      .body(Body::from(vec![0xFFu8, 0xFE]))
      .expect("build request");
    assert_eq!(
      status_of(read_json_with_limit(req, 1024).await).await,
      StatusCode::BAD_REQUEST
    );
  }
}
