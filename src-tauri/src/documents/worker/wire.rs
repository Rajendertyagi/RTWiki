//! Framed worker wire protocol: request/response JSON and error translation.
//!
//! Request frame: `u64 LE header_len | header JSON | raw document bytes`.
//!
//! Response frames are versioned:
//! - protocol 1 (the original frame): `u64 LE payload_len | JSON`, with image
//!   bytes base64-encoded inside `ExtractedImage`'s serde representation.
//! - protocol 2: `u64 LE payload_len | header JSON | blob_0 | ...`, where each
//!   blob is `u64 LE len | raw bytes` and the header's `image_blobs` lists the
//!   blob lengths in `document.images` order. The JSON header no longer
//!   carries the image bytes, so each image crosses the pipe once instead of
//!   base64-inflated through JSON.
//!
//! A parent asks for the frame it can read with the request's
//! `response_protocol` field (default 1, so a request from an older parent
//! gets the old frame). This build writes and reads protocol 2, and still
//! reads 1.

use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, ExtractedDocument, ParseLimits, RefusalDetail,
};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub(super) const MAX_HEADER_BYTES: u64 = 1024 * 1024;
/// Ceiling on the framed response the parent allocates from the length
/// prefix. Kept at 512 MiB: the per-image caps in `pdf` bound one image, but
/// a document may embed many, so no smaller value is justified by evidence.
/// For protocol 2 it bounds the header plus every blob together.
pub(super) const MAX_RESPONSE_BYTES: u64 = 512 * 1024 * 1024;

/// Response framing this build writes and understands. Protocol 1 is kept
/// readable for backward compatibility.
pub(super) const RESPONSE_PROTOCOL_VERSION: u32 = 2;

fn default_protocol_version() -> u32 {
  1
}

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
  /// Response framing the parent can read (see the module docs). Defaults to
  /// 1 so a request written before the binary-image frame gets the old one.
  #[serde(default = "default_protocol_version")]
  pub(super) response_protocol: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct WorkerResponse {
  /// Response framing this payload uses. Absent means 1.
  #[serde(default = "default_protocol_version")]
  pub(super) protocol: u32,
  pub(super) ok: bool,
  #[serde(default)]
  pub(super) document: Option<ExtractedDocument>,
  #[serde(default)]
  pub(super) error: Option<WireError>,
  /// Protocol 2 only: byte lengths of the blobs that follow the JSON header,
  /// in `document.images` order. Empty in protocol 1.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub(super) image_blobs: Vec<u64>,
}

impl WorkerResponse {
  pub(super) fn success(document: ExtractedDocument) -> Self {
    WorkerResponse {
      protocol: RESPONSE_PROTOCOL_VERSION,
      ok: true,
      document: Some(document),
      error: None,
      image_blobs: Vec::new(),
    }
  }

  pub(super) fn refusal(wire: WireError) -> Self {
    WorkerResponse {
      protocol: RESPONSE_PROTOCOL_VERSION,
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

/// Writes one response frame in `protocol` framing. In protocol 2 the image
/// bytes are moved out of the JSON header into trailing blobs; in protocol 1
/// they stay base64 inside the header.
pub(super) fn write_response_frame(
  mut response: WorkerResponse,
  protocol: u32,
  out: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
  let mut blobs: Vec<Vec<u8>> = Vec::new();
  if protocol >= RESPONSE_PROTOCOL_VERSION {
    if let Some(document) = response.document.as_mut() {
      for image in &mut document.images {
        blobs.push(std::mem::take(&mut image.bytes));
      }
    }
    response.protocol = RESPONSE_PROTOCOL_VERSION;
    response.image_blobs = blobs.iter().map(|blob| blob.len() as u64).collect();
  } else {
    response.protocol = 1;
    response.image_blobs.clear();
  }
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

  match response.protocol {
    // Legacy frame: image bytes arrived base64 inside the JSON.
    1 => Ok(response),
    RESPONSE_PROTOCOL_VERSION => {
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
    other => Err(format!("unsupported worker response protocol {other}")),
  }
}
