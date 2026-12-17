//! Detection result (Bun `DetectedUpload`, detect-upload.ts:57-96).

use crate::documents::trait_api::{DocumentFormat, ExtractedDocument};

use super::formats::{AcceptedImageFormat, AcceptedMediaFormat};

/// The shape questions routing asks of an upload. Implemented by the
/// pre-parse classification (`pipeline::detect::ClassifiedUpload`) and by the
/// resolved [`DetectedUpload`], so routing has one definition for both
/// stages of detection.
pub trait UploadShape {
    fn kind(&self) -> UploadKind;
    fn mime(&self) -> &'static str;
    fn ext(&self) -> &'static str;
}

/// What kind of upload was detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadKind {
    Text,
    Document,
    LegacyDocument,
    Image,
    Media,
}

/// The detection outcome the pipeline routes on. Documents carry their one
/// extraction (the Phase 6 worker already returned Markdown + search text +
/// images + warnings), so conversion never parses twice.
#[derive(Debug, Clone)]
pub enum DetectedUpload {
    Text {
        format: DocumentFormat,
        /// Raw, unflattened text; line breaks preserved, never truncated.
        raw_text: String,
        truncated: bool,
    },
    Document {
        format: DocumentFormat,
        extracted: Box<ExtractedDocument>,
    },
    /// Legacy binary Office (CFB): stored view-only, no extraction.
    LegacyDocument { format: DocumentFormat },
    Image {
        format: AcceptedImageFormat,
        width: Option<u64>,
        height: Option<u64>,
    },
    Media { format: AcceptedMediaFormat },
}

impl DetectedUpload {
    pub fn kind(&self) -> UploadKind {
        UploadShape::kind(self)
    }

    /// The recorded MIME type (our allowlist's value, never the uploader's).
    pub fn mime(&self) -> &'static str {
        UploadShape::mime(self)
    }

    /// The extension of the detected format.
    pub fn ext(&self) -> &'static str {
        UploadShape::ext(self)
    }
}

impl UploadShape for DetectedUpload {
    fn kind(&self) -> UploadKind {
        match self {
            DetectedUpload::Text { .. } => UploadKind::Text,
            DetectedUpload::Document { .. } => UploadKind::Document,
            DetectedUpload::LegacyDocument { .. } => UploadKind::LegacyDocument,
            DetectedUpload::Image { .. } => UploadKind::Image,
            DetectedUpload::Media { .. } => UploadKind::Media,
        }
    }

    fn mime(&self) -> &'static str {
        match self {
            DetectedUpload::Text { format, .. }
            | DetectedUpload::Document { format, .. }
            | DetectedUpload::LegacyDocument { format } => format.mime(),
            DetectedUpload::Image { format, .. } => format.mime,
            DetectedUpload::Media { format } => format.mime,
        }
    }

    fn ext(&self) -> &'static str {
        match self {
            DetectedUpload::Text { format, .. }
            | DetectedUpload::Document { format, .. }
            | DetectedUpload::LegacyDocument { format } => format.ext(),
            DetectedUpload::Image { format, .. } => format.ext,
            DetectedUpload::Media { format } => format.ext,
        }
    }
}
