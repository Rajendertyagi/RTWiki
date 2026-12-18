//! Framed worker wire protocol: request/response JSON and error translation.
//!
//! Request frame: `u64 LE header_len | header JSON | raw document bytes`.
//!
//! Response frame: `u64 LE payload_len | header JSON | (u64 LE blob_len |
//! blob bytes)*`, where the header's `image_blobs` lists the blob lengths in
//! `document.images` order. The JSON header never carries the image bytes
//! (`ExtractedImage::bytes` is `#[serde(skip)]`), so each image crosses the
//! pipe once as a raw blob instead of base64-inflated through JSON.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ParseLimits, RefusalDetail,
};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub(super) const MAX_HEADER_BYTES: u64 = 1024 * 1024;
/// Ceiling on the framed response the parent allocates from the length
/// prefix. Kept at 512 MiB: the per-image caps in `pdf` bound one image, but
/// a document may embed many, so no smaller value is justified by evidence.
/// It bounds the header plus every blob together.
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
  /// Byte lengths of the blobs that follow the JSON header, in
  /// `document.images` order.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub(super) image_blobs: Vec<u64>,
}

impl WorkerResponse {
  pub(super) fn success(document: ExtractedDocument) -> Self {
    WorkerResponse {
      ok: true,
      document: Some(document),
      error: None,
      image_blobs: Vec::new(),
    }
  }

  pub(super) fn refusal(wire: WireError) -> Self {
    WorkerResponse {
      ok: false,
      document: None,
      error: Some(wire),
      image_blobs: Vec::new(),
    }
  }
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
  let detail = wire.detail.as_deref().map(|d| match d {
    "limit_exceeded" => RefusalDetail::LimitExceeded,
    "timeout" => RefusalDetail::Timeout,
    _ => RefusalDetail::Malformed,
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
    _ => DocumentParseError::WorkerFailed(format!("unrecognised worker refusal: {}", wire.reason)),
  }
}

/// Writes one response frame: `u64 LE payload_len | header JSON |
/// (u64 LE blob_len | blob bytes)*`. The image bytes are moved out of the JSON
/// header into the trailing blobs, listed by `image_blobs` in
/// `document.images` order.
pub(super) fn write_response_frame(
  mut response: WorkerResponse,
  out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
  let mut blobs: Vec<Vec<u8>> = Vec::new();
  if let Some(document) = response.document.as_mut() {
    for image in &mut document.images {
      blobs.push(std::mem::take(&mut image.bytes));
    }
  }
  response.image_blobs = blobs.iter().map(|blob| blob.len() as u64).collect();
  let payload = serde_json::to_vec(&response)?;
  out.write_all(&(payload.len() as u64).to_le_bytes())?;
  out.write_all(&payload)?;
  for blob in &blobs {
    out.write_all(&(blob.len() as u64).to_le_bytes())?;
    out.write_all(blob)?;
  }
  out.flush()?;
  Ok(())
}

/// Reads one response frame, enforcing the response ceiling before every
/// allocation: the length prefix, each blob length and the running total are
/// all checked, so an oversized frame is refused without reserving its memory.
pub(super) fn read_response_frame(input: &mut impl Read) -> Result<WorkerResponse, String> {
  let mut len_buf = [0u8; 8];
  input
    .read_exact(&mut len_buf)
    .map_err(|err| format!("read response length: {err}"))?;
  let len = u64::from_le_bytes(len_buf);
  if len > MAX_RESPONSE_BYTES {
    return Err("worker response too large".to_string());
  }
  let mut payload = vec![0u8; len as usize];
  input
    .read_exact(&mut payload)
    .map_err(|err| format!("read response payload: {err}"))?;
  let mut response: WorkerResponse =
    serde_json::from_slice(&payload).map_err(|err| format!("decode response: {err}"))?;

  let blob_lengths = std::mem::take(&mut response.image_blobs);
  let mut total = payload.len() as u64;
  match response.document.as_mut() {
    Some(document) => {
      if blob_lengths.len() != document.images.len() {
        return Err(format!(
          "worker response declared {} image blobs for {} images",
          blob_lengths.len(),
          document.images.len()
        ));
      }
      for (image, blob_len) in document.images.iter_mut().zip(blob_lengths) {
        total = total
          .checked_add(8)
          .and_then(|total| total.checked_add(blob_len))
          .filter(|total| *total <= MAX_RESPONSE_BYTES)
          .ok_or_else(|| "worker response too large".to_string())?;
        let mut blob_len_buf = [0u8; 8];
        input
          .read_exact(&mut blob_len_buf)
          .map_err(|err| format!("read image blob length: {err}"))?;
        if u64::from_le_bytes(blob_len_buf) != blob_len {
          return Err("worker response image blob length mismatch".to_string());
        }
        let mut bytes = vec![0u8; blob_len as usize];
        input
          .read_exact(&mut bytes)
          .map_err(|err| format!("read image blob: {err}"))?;
        image.bytes = bytes;
      }
    }
    None if blob_lengths.is_empty() => {}
    None => return Err("worker response carried image blobs without a document".to_string()),
  }
  Ok(response)
}
