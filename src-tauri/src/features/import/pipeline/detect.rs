//! Upload detection (detect-upload.ts `detectUpload`) through the worker
//! pool.
//!
//! Detection is split in two so the expensive parse can be told what the
//! consumer will use: [`classify_upload`] decides the upload's shape (kind,
//! format, raw text) without parsing containers, the caller resolves the
//! import intent from that shape, and [`resolve_upload`] runs the parser
//! with the resulting [`ExtractionWants`].

use crate::documents::trait_api::{
  flatten_search_text, DocumentFormat, DocumentParseError, ExtractedDocument, ExtractionWants,
};
use crate::features::import::models::{
  AcceptedImageFormat, AcceptedMediaFormat, DetectedUpload, IngestDependencies, IngestFailure,
  IngestRejectionReason, UploadShape,
};

use super::images::{
  detect_image_format, detect_media_format, looks_like_svg, pixel_count, read_dimensions,
};

/// Detection outcome before parsing: everything routing asks about, with a
/// container's extracted payload not yet produced.
#[derive(Debug, Clone)]
pub enum ClassifiedUpload {
  Text {
    format: DocumentFormat,
    raw_text: String,
    truncated: bool,
  },
  Document {
    format: DocumentFormat,
  },
  LegacyDocument {
    format: DocumentFormat,
  },
  Image {
    format: AcceptedImageFormat,
    width: Option<u64>,
    height: Option<u64>,
  },
  Media {
    format: AcceptedMediaFormat,
  },
}

impl UploadShape for ClassifiedUpload {
  fn kind(&self) -> crate::features::import::models::UploadKind {
    use crate::features::import::models::UploadKind;
    match self {
      ClassifiedUpload::Text { .. } => UploadKind::Text,
      ClassifiedUpload::Document { .. } => UploadKind::Document,
      ClassifiedUpload::LegacyDocument { .. } => UploadKind::LegacyDocument,
      ClassifiedUpload::Image { .. } => UploadKind::Image,
      ClassifiedUpload::Media { .. } => UploadKind::Media,
    }
  }

  fn mime(&self) -> &'static str {
    match self {
      ClassifiedUpload::Text { format, .. }
      | ClassifiedUpload::Document { format }
      | ClassifiedUpload::LegacyDocument { format } => format.mime(),
      ClassifiedUpload::Image { format, .. } => format.mime,
      ClassifiedUpload::Media { format } => format.mime,
    }
  }

  fn ext(&self) -> &'static str {
    match self {
      ClassifiedUpload::Text { format, .. }
      | ClassifiedUpload::Document { format }
      | ClassifiedUpload::LegacyDocument { format } => format.ext(),
      ClassifiedUpload::Image { format, .. } => format.ext,
      ClassifiedUpload::Media { format } => format.ext,
    }
  }
}

/// Picks the production parser that supports `format`, in dispatch order.
fn parser_id_for(format: DocumentFormat) -> Option<&'static str> {
  crate::documents::all_parsers()
    .into_iter()
    .find(|parser| parser.supports(format))
    .map(|parser| parser.parser_id())
}

/// Runs one parse through the Phase 6 worker pool (hard deadline, bounded
/// concurrency). The pool awaits a permit before copying bytes or spawning,
/// and its blocking half runs on Tokio's blocking pool, never on a request
/// thread or the DB thread.
pub async fn extract_through_worker(
  format: DocumentFormat,
  bytes: &[u8],
  wants: ExtractionWants,
  deps: &IngestDependencies,
) -> Result<ExtractedDocument, DocumentParseError> {
  let parser_id = parser_id_for(format).ok_or_else(|| DocumentParseError::UnsupportedParser {
    parser_id: format.ext().to_string(),
  })?;
  let pool = deps.parser_pool.clone();
  let limits = deps.limits.clone();
  pool
    .parse_report(parser_id, format, bytes, &limits, wants)
    .await
    .result
}

/// Maps a document-detection refusal to Bun's `IngestFailure`
/// (`fromDetectFailure`, `ingest-file.ts:112-129`).
fn from_detect_failure(err: DocumentParseError) -> IngestFailure {
  match err {
    DocumentParseError::Empty => {
      IngestFailure::reject(IngestRejectionReason::Empty, 400, "That file is empty.")
    }
    DocumentParseError::UnsupportedType => IngestFailure::reject(
      IngestRejectionReason::UnsupportedType,
      415,
      "That file type is not supported.",
    ),
    DocumentParseError::LegacyOffice => IngestFailure::reject(
      IngestRejectionReason::LegacyOffice,
      422,
      "Save as .docx, .xlsx or .pptx and try again.",
    ),
    DocumentParseError::PasswordProtected => IngestFailure::reject(
      IngestRejectionReason::PasswordProtected,
      422,
      "Remove the password and try again.",
    ),
    DocumentParseError::ExtractFailed { .. }
    | DocumentParseError::ConversionFailed
    | DocumentParseError::WorkerTimeout
    | DocumentParseError::WorkerFailed(_)
    | DocumentParseError::UnsupportedParser { .. } => IngestFailure::reject(
      IngestRejectionReason::ExtractFailed,
      422,
      "That document could not be opened.",
    ),
  }
}

/// A document container that was identified but could not be read: same
/// final answer as Bun's recognised-then-refused path.
fn extract_failure(err: DocumentParseError) -> IngestFailure {
  match err {
    // The container opened but held nothing convertible: Bun's convert
    // path answers `conversion_failed`, not "could not be opened".
    DocumentParseError::ConversionFailed => IngestFailure::reject(
      IngestRejectionReason::ConversionFailed,
      422,
      super::content::CONVERSION_FAILED_MESSAGE,
    ),
    DocumentParseError::WorkerTimeout | DocumentParseError::WorkerFailed(_) => {
      IngestFailure::reject(
        IngestRejectionReason::ExtractFailed,
        422,
        "That document could not be opened.",
      )
    }
    DocumentParseError::PasswordProtected => IngestFailure::reject(
      IngestRejectionReason::PasswordProtected,
      422,
      "Remove the password and try again.",
    ),
    other => from_detect_failure(other),
  }
}

/// The synchronous classification half: document detection first so bytes
/// outrank the reported type, then the image and media allowlists. Runs on a
/// blocking thread (ZIP scans, CFB walks and text decoding are CPU work).
fn classify_blocking(
  bytes: &[u8],
  reported_type: Option<&str>,
  deps: &IngestDependencies,
) -> Result<ClassifiedUpload, IngestFailure> {
  let document = crate::documents::detect::detect_document(bytes, reported_type, &deps.limits);
  match document {
    Ok(crate::documents::detect::DetectedDocument::SignaturelessText {
      format,
      raw_text,
      truncated,
    }) => {
      return Ok(ClassifiedUpload::Text {
        format,
        raw_text,
        truncated,
      })
    }
    Ok(crate::documents::detect::DetectedDocument::LegacyDocument { format }) => {
      return Ok(ClassifiedUpload::LegacyDocument { format })
    }
    Ok(crate::documents::detect::DetectedDocument::Container { format }) => {
      return Ok(ClassifiedUpload::Document { format })
    }
    Err(err)
      if matches!(
        err,
        DocumentParseError::Empty
          | DocumentParseError::ExtractFailed { .. }
          | DocumentParseError::LegacyOffice
          | DocumentParseError::PasswordProtected
      ) =>
    {
      // Final answers: reading these as an image would replace the
      // real diagnosis with "unsupported".
      return Err(from_detect_failure(err));
    }
    Err(_) => {}
  }

  // Image next (SVG is its own refusal).
  if looks_like_svg(bytes) {
    return Err(IngestFailure::reject(
      IngestRejectionReason::SvgNotSupported,
      415,
      "SVG files are not supported.",
    ));
  }
  if let Some(format) = detect_image_format(bytes) {
    let (width, height) = read_dimensions(bytes, format);
    if let Some(pixels) = pixel_count(width, height) {
      if pixels > deps.max_image_pixels as u128 {
        return Err(IngestFailure::reject(
          IngestRejectionReason::TooManyPixels,
          413,
          "That image has too many pixels.",
        ));
      }
    }
    return Ok(ClassifiedUpload::Image {
      format,
      width,
      height,
    });
  }

  if let Some(format) = detect_media_format(bytes) {
    return Ok(ClassifiedUpload::Media { format });
  }

  Err(IngestFailure::reject(
    IngestRejectionReason::UnsupportedType,
    415,
    "That file type is not supported.",
  ))
}

/// Everything the blocking detect stage produces: the classification, the
/// file checksum, (for CSV text) the bounded table conversion, and (for any
/// text) the flattened search text.
pub struct ClassifiedInput {
  pub upload: ClassifiedUpload,
  pub checksum: String,
  pub csv_table: Option<(String, Vec<crate::features::import::models::IngestWarning>)>,
  /// `flatten_search_text` output for text uploads, computed here because
  /// the raw text is already decoded on this blocking thread.
  pub search_text: Option<String>,
}

/// Flattened search text for a classified upload: only text carries it.
fn search_text_for(upload: &ClassifiedUpload, max_units: usize) -> Option<String> {
  match upload {
    ClassifiedUpload::Text { raw_text, .. } => Some(flatten_search_text(raw_text, max_units).0),
    _ => None,
  }
}

/// Classify an upload without parsing any container. The CPU-heavy work
/// (ZIP/CFB inspection, full text decoding, SHA-256, CSV table conversion,
/// search-text flattening) runs in one blocking stage that owns the bytes,
/// never on a Tokio worker.
pub async fn classify_upload(
  bytes: &bytes::Bytes,
  reported_type: Option<&str>,
  deps: &IngestDependencies,
) -> Result<ClassifiedInput, IngestFailure> {
  // A refcount, not a copy: the blocking stage reads the same buffer.
  let bytes = bytes.clone();
  let reported_type = reported_type.map(str::to_string);
  let deps = deps.clone();
  tokio::task::spawn_blocking(move || {
    let upload = classify_blocking(&bytes, reported_type.as_deref(), &deps)?;
    let checksum = super::bytes::checksum_of(&bytes);
    let csv_table = match &upload {
      ClassifiedUpload::Text {
        format, raw_text, ..
      } if *format == DocumentFormat::Csv => Some(super::csv::csv_to_markdown(raw_text)),
      _ => None,
    };
    let search_text = search_text_for(&upload, deps.limits.max_text_source_chars);
    Ok(ClassifiedInput {
      upload,
      checksum,
      csv_table,
      search_text,
    })
  })
  .await
  .map_err(|_| {
    IngestFailure::reject(
      IngestRejectionReason::ExtractFailed,
      422,
      "That document could not be opened.",
    )
  })?
}

/// Resolve a classification into the upload the pipeline consumes, running
/// the container parser with the consumer's [`ExtractionWants`].
pub async fn resolve_upload(
  classified: ClassifiedUpload,
  bytes: &[u8],
  wants: ExtractionWants,
  deps: &IngestDependencies,
) -> Result<DetectedUpload, IngestFailure> {
  match classified {
    ClassifiedUpload::Text {
      format,
      raw_text,
      truncated,
    } => Ok(DetectedUpload::Text {
      format,
      raw_text,
      truncated,
    }),
    ClassifiedUpload::LegacyDocument { format } => Ok(DetectedUpload::LegacyDocument { format }),
    ClassifiedUpload::Image {
      format,
      width,
      height,
    } => Ok(DetectedUpload::Image {
      format,
      width,
      height,
    }),
    ClassifiedUpload::Media { format } => Ok(DetectedUpload::Media { format }),
    ClassifiedUpload::Document { format } => {
      let extracted = extract_through_worker(format, bytes, wants, deps)
        .await
        .map_err(extract_failure)?;
      Ok(DetectedUpload::Document {
        format,
        extracted: Box::new(extracted),
      })
    }
  }
}

/// The full detection step (classify then resolve wanting everything).
pub async fn detect_upload(
  bytes: &bytes::Bytes,
  reported_type: Option<&str>,
  deps: &IngestDependencies,
) -> Result<DetectedUpload, IngestFailure> {
  let classified = classify_upload(bytes, reported_type, deps).await?;
  resolve_upload(classified.upload, bytes, ExtractionWants::ALL, deps).await
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The search text computed in the blocking stage must equal the inline
  /// `flatten_search_text` the old async-thread code produced.
  #[tokio::test]
  async fn blocking_stage_search_text_equals_the_inline_flatten() {
    use crate::documents::worker::ParserWorkerPool;
    use crate::features::import::models::IngestDependencies;
    use std::sync::Arc;

    // The pool is never used: a signatureless text upload never reaches it.
    let deps = IngestDependencies::new(Arc::new(ParserWorkerPool::with_exe(
      std::path::PathBuf::new(),
      1,
    )));
    for raw in ["  a\tb \n\n c  ", "plain", "héllo wörld"] {
      let bytes = bytes::Bytes::from(raw.as_bytes().to_vec());
      let classified = classify_upload(&bytes, Some("text/plain"), &deps)
        .await
        .expect("text classifies");
      assert_eq!(
        classified.search_text,
        Some(flatten_search_text(raw, deps.limits.max_text_source_chars).0),
        "{raw:?}"
      );
    }
  }

  /// A container that opened but held nothing convertible is Bun's
  /// `conversion_failed`, not "could not be opened"; transport failures
  /// stay `extract_failed`.
  #[test]
  fn extract_failure_keeps_conversion_failed_apart_from_extract_failed() {
    let failure = extract_failure(DocumentParseError::ConversionFailed);
    assert_eq!(failure.reason, IngestRejectionReason::ConversionFailed);
    assert_eq!(failure.status, 422);
    assert_eq!(
      failure.message,
      super::super::content::CONVERSION_FAILED_MESSAGE
    );

    for error in [
      DocumentParseError::WorkerTimeout,
      DocumentParseError::WorkerFailed("worker died".to_string()),
      DocumentParseError::ExtractFailed {
        detail: crate::documents::trait_api::RefusalDetail::Malformed,
      },
    ] {
      let failure = extract_failure(error);
      assert_eq!(failure.reason, IngestRejectionReason::ExtractFailed);
      assert_eq!(failure.message, "That document could not be opened.");
    }

    // The password answer is its own, mapped reason.
    let failure = extract_failure(DocumentParseError::PasswordProtected);
    assert_eq!(failure.reason, IngestRejectionReason::PasswordProtected);
  }
}
