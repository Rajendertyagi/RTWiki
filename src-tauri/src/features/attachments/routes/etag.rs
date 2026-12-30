//! RFC 9110 `If-None-Match` byte-oriented weak comparison and shared byte
//! response header finalization for immutable attachment representations
//! (`ETag: "<uuid>"`).

use crate::features::attachments::models::{
  accepted_document_format_for, content_disposition, AttachmentKind, AttachmentRecord,
};
use crate::http::with_document_csp;
use axum::{
  http::{header, HeaderMap, HeaderValue},
  response::Response,
};

/// RFC 9110 §5.6.3 optional whitespace (`SP / HTAB`).
fn is_ows(byte: u8) -> bool {
  byte == b' ' || byte == b'\t'
}

/// RFC 9110 §8.8.3 `etagc = %x21 / %x23-7E / obs-text` (`%x80-FF`).
fn is_etagc(byte: u8) -> bool {
  byte == 0x21 || (0x23..=0x7E).contains(&byte) || byte >= 0x80
}

/// Evaluates all `If-None-Match` header fields against `current_opaque_tag`
/// using RFC 9110 §13.1.2 / §8.8.3.2 weak comparison on raw header bytes.
///
/// - Handles valid non-UTF-8 `obs-text` opaque-tag bytes.
/// - Scans quoted entity-tags directly (never splits on commas inside quotes).
/// - Tolerates empty list members (RFC 9110 §5.6.1.2).
/// - Rejects mixed wildcard/tag lists (`*, "id"`, `"id", *`, or `*` alongside
///   any other `If-None-Match` header field, even an empty/whitespace-only one)
///   and any malformed member by failing closed (`false` -> fall through to
///   `200 OK`).
pub(super) fn if_none_match_matches(headers: &HeaderMap, current_opaque_tag: &[u8]) -> bool {
  let mut header_count: usize = 0;
  let mut wildcard_count: usize = 0;
  let mut saw_tag = false;
  let mut saw_comma = false;
  let mut matched = false;

  for value in headers.get_all(header::IF_NONE_MATCH) {
    header_count += 1;
    let raw = value.as_bytes();
    let mut i = 0;

    while i < raw.len() {
      while i < raw.len() && is_ows(raw[i]) {
        i += 1;
      }
      if i >= raw.len() {
        break;
      }
      if raw[i] == b',' {
        saw_comma = true;
        i += 1;
        continue;
      }

      if raw[i] == b'*' {
        wildcard_count += 1;
        i += 1;
        while i < raw.len() && is_ows(raw[i]) {
          i += 1;
        }
        if i < raw.len() {
          if raw[i] == b',' {
            saw_comma = true;
            i += 1;
          } else {
            return false;
          }
        }
        continue;
      }

      // Optional case-sensitive weak prefix `W/` (RFC 9110 §8.8.3).
      if raw[i..].starts_with(b"W/") {
        i += 2;
      }
      if i >= raw.len() || raw[i] != b'"' {
        return false;
      }
      i += 1;
      let tag_start = i;
      while i < raw.len() && raw[i] != b'"' {
        if !is_etagc(raw[i]) {
          return false;
        }
        i += 1;
      }
      if i >= raw.len() {
        // Unclosed quote.
        return false;
      }
      let opaque = &raw[tag_start..i];
      i += 1; // consume closing '"'
      saw_tag = true;
      if opaque == current_opaque_tag {
        matched = true;
      }

      while i < raw.len() && is_ows(raw[i]) {
        i += 1;
      }
      if i < raw.len() {
        if raw[i] == b',' {
          saw_comma = true;
          i += 1;
        } else {
          return false;
        }
      }
    }
  }

  if wildcard_count > 0 {
    return wildcard_count == 1 && header_count == 1 && !saw_tag && !saw_comma;
  }
  matched
}

/// Applies the shared cache, security, ETag, and document headers to a byte
/// response (`200 OK` or `304 Not Modified`).
pub(super) fn finalize_byte_response(
  mut response: Response,
  record: &AttachmentRecord,
  disposition_kind: &str,
  csp: &str,
) -> Response {
  let headers = response.headers_mut();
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

#[cfg(test)]
#[path = "etag_tests.rs"]
mod tests;
