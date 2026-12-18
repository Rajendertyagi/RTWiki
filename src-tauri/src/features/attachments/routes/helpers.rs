//! Pagination constants, the wrong-method/not-found fallbacks, the query
//! string parsing shared by the attachment handlers and the one 500 answer
//! for the slice's typed errors.

use crate::core::error::{internal_error_response, json_error, not_found_response};
use crate::core::logging::SharedLogger;
use crate::features::attachments::models::AttachmentError;
use crate::features::pages::models::is_js_whitespace;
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
  json_error(StatusCode::NOT_FOUND, "Not found")
}

// ---------------------------------------------------------------------------
// Query parsing (Hono `c.req.query` semantics, as in the pages routes:
// first value wins, `+` decodes to space, malformed escapes stay literal)
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| -> Option<u8> {
          match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
          }
        };
        match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
          (Some(hi), Some(lo)) => {
            out.push(hi * 16 + lo);
            i += 3;
          }
          _ => {
            out.push(bytes[i]);
            i += 1;
          }
        }
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn query_first(query: Option<&str>, name: &str) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == name {
      return Some(percent_decode(value));
    }
  }
  None
}

/// JS `Number(raw)` for the pagination parameters
/// (`attachment-routes.ts:326-327`): whitespace-trimmed, empty is 0,
/// `0x`/`0b`/`0o` literals accepted, anything unparseable is NaN.
pub(crate) fn js_number(raw: &str) -> f64 {
  let trimmed = raw.trim_matches(is_js_whitespace);
  if trimmed.is_empty() {
    return 0.0;
  }
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
  }
  trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

pub(crate) fn is_integer(value: f64) -> bool {
  value.is_finite() && value.fract() == 0.0
}
