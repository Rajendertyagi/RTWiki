//! Framed worker wire protocol: request/response JSON and error translation.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ParseLimits, RefusalDetail,
};
use serde::{Deserialize, Serialize};

pub(super) const MAX_HEADER_BYTES: u64 = 1024 * 1024;
/// Ceiling on the framed response the parent allocates from the length
/// prefix. Kept at 512 MiB: the per-image caps in `pdf` bound one image, but
/// a document may embed many, so no smaller value is justified by evidence.
pub(super) const MAX_RESPONSE_BYTES: u64 = 512 * 1024 * 1024;

fn default_true() -> bool {
  true
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WorkerRequest {
  pub(super) parser_id: String,
  pub(super) format: DocumentFormat,
  pub(super) byte_len: u64,
  pub(super) limits: ParseLimits,
  /// What the consumer will use; lets the child skip Markdown rendering and
  /// image extraction (and their warnings) for an attachment-only ingest.
  /// Defaults keep older frames meaning "everything".
  #[serde(default = "default_true")]
  pub(super) want_markdown: bool,
  #[serde(default = "default_true")]
  pub(super) want_images: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WorkerResponse {
  pub(super) ok: bool,
  #[serde(default)]
  pub(super) document: Option<ExtractedDocument>,
  #[serde(default)]
  pub(super) error: Option<WireError>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WireError {
  pub(super) reason: String,
  #[serde(default)]
  pub(super) detail: Option<String>,
  #[serde(default)]
  pub(super) parser_id: Option<String>,
  #[serde(default)]
  pub(super) message: Option<String>,
}

pub(super) fn error_to_wire(err: &DocumentParseError) -> WireError {
  WireError {
    reason: err.rejection_reason().to_string(),
    detail: err.refusal_detail().map(|d| d.as_str().to_string()),
    parser_id: match err {
      DocumentParseError::UnsupportedParser { parser_id } => Some(parser_id.clone()),
      _ => None,
    },
    message: match err {
      DocumentParseError::WorkerFailed(message) => Some(message.clone()),
      _ => None,
    },
  }
}

pub(super) fn error_from_wire(wire: WireError) -> DocumentParseError {
  let detail = wire.detail.as_deref().and_then(|d| match d {
    "limit_exceeded" => Some(RefusalDetail::LimitExceeded),
    "timeout" => Some(RefusalDetail::Timeout),
    _ => Some(RefusalDetail::Malformed),
  });
  match wire.reason.as_str() {
    "empty" => DocumentParseError::Empty,
    // UnsupportedParser rides the unsupported_type code on the wire; the
    // parser_id field distinguishes it from a genuine unsupported_type.
    "unsupported_type" => match wire.parser_id {
      Some(parser_id) => DocumentParseError::UnsupportedParser { parser_id },
      None => DocumentParseError::UnsupportedType,
    },
    "legacy_office" => DocumentParseError::LegacyOffice,
    "password_protected" => DocumentParseError::PasswordProtected,
    "conversion_failed" => DocumentParseError::ConversionFailed,
    "extract_failed" => DocumentParseError::ExtractFailed {
      detail: detail.unwrap_or(RefusalDetail::Malformed),
    },
    _ => DocumentParseError::WorkerFailed(format!(
      "unrecognised worker refusal: {}",
      wire.reason
    )),
  }
}
