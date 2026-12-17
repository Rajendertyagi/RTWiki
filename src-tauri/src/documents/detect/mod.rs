//! Byte-first document detection — port of Bun's
//! `src/server/ingest/detect-upload.ts` + `src/server/attachments/
//! document-detect.ts` classification half.
//!
//! Bun asks `file-type` for the container format and hands officeparser a
//! hint; this port classifies structurally instead (ZIP central directory,
//! `[Content_Types].xml`, ODF/EPUB `mimetype` entry, CFB directory stream
//! names) because the bytes — not a library's opinion — are the authority
//! either way. Outcomes and refusal codes are identical for well-formed
//! inputs; the one documented divergence is a corrupt CFB whose directory
//! is unreadable (Bun's parser probe can still answer password_protected
//! there; see `classify_cfb`).
//!
//! Resource limits are enforced here, before any parser runs: the ZIP
//! central directory is scanned in memory (entry count + declared
//! uncompressed sizes) and refused when it crosses Bun's ceilings. Nothing
//! is extracted to disk.

mod cfb;
mod magic;
mod zip;
mod zip_detect;

pub use cfb::read_cfb_stream_names;
pub use magic::{decode_text, looks_like_text};
pub use zip::{scan_zip_central_directory, ZipEntryInfo};

use crate::documents::trait_api::{utf16_len, DocumentFormat, DocumentParseError, ParseLimits};
use cfb::classify_cfb;
use magic::{is_cfb, looks_like_pdf, looks_like_rtf, looks_like_zip};
use zip_detect::detect_zip;

/// What detection decided. Mirrors Bun's `DetectedUpload` document variants
/// (`detect-upload.ts:57-86`) minus the retained AST (adapters re-derive
/// what they need from the bytes under the worker's hard deadline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedDocument {
  /// Bytes identify a container format; a parser should run.
  Container { format: DocumentFormat },
  /// Legacy binary Office (CFB): stored view-only, no extraction.
  LegacyDocument { format: DocumentFormat },
  /// Signature-less text (txt/md/html/csv) identified by the reported type.
  SignaturelessText {
    format: DocumentFormat,
    raw_text: String,
    truncated: bool,
  },
}

/// Classify an upload's bytes. `reported_type` is consulted only where Bun
/// consults it: as a hint for signature-less formats (and TEX), and as a
/// container hint for ZIPs structural detection cannot name.
pub fn detect_document(
  bytes: &[u8],
  reported_type: Option<&str>,
  limits: &ParseLimits,
) -> Result<DetectedDocument, DocumentParseError> {
  if bytes.is_empty() {
    return Err(DocumentParseError::Empty);
  }
  if bytes.len() as u64 > limits.max_input_bytes {
    return Err(DocumentParseError::limit_exceeded());
  }

  // OLE/CFB is ambiguous and decided first, exactly as in Bun
  // (detect-upload.ts:170-176).
  if is_cfb(bytes) {
    return classify_cfb(bytes).map(|format| DetectedDocument::LegacyDocument { format });
  }

  if looks_like_pdf(bytes) {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Pdf,
    });
  }

  if looks_like_zip(bytes) {
    return detect_zip(bytes, reported_type, limits);
  }

  if looks_like_rtf(bytes) {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Rtf,
    });
  }

  // TEX has no magic number: Bun hints the parser from the reported type,
  // gated on plausible text (document-detect.ts:468-478).
  if let Some(format) = reported_type.and_then(DocumentFormat::from_mime) {
    if format == DocumentFormat::Tex && looks_like_text(bytes) {
      return Ok(DetectedDocument::Container { format });
    }
  }

  // Signature-less branch: only now may the reported type decide, and only
  // for formats the allowlist marks signature-less (detect-upload.ts:204-222).
  let signatureless = reported_type
    .and_then(DocumentFormat::signatureless_for_mime)
    .ok_or(DocumentParseError::UnsupportedType)?;
  if !looks_like_text(bytes) {
    return Err(DocumentParseError::UnsupportedType);
  }
  let raw_text = decode_text(bytes).into_owned();
  let truncated = utf16_len(&raw_text) > limits.max_text_source_chars;
  Ok(DetectedDocument::SignaturelessText {
    format: signatureless,
    raw_text,
    truncated,
  })
}
