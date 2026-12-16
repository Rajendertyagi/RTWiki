//! Canonical types for the one shared ingestion pipeline (plan Phase 7;
//! port of `src/server/ingest/ingest-types.ts`, `detect-upload.ts`,
//! `routing.ts` and the shared image/media format policy).
//!
//! The pipeline is consumed by both the attachment upload route and the
//! import route family; no route owns detection or conversion logic.
//! Refusals are structured values ([`IngestFailure`]), never thrown
//! strings, so the HTTP layer maps them to Bun's exact statuses and
//! codes without guessing.

use crate::documents::trait_api::{DocumentFormat, ExtractedDocument};
use crate::documents::worker::ParserWorkerPool;
use crate::features::pages::models::{NoteColor, NoteIcon, PageType};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Intents
// ---------------------------------------------------------------------------

/// The three import intents (`IMPORT_INTENTS`, `src/shared/schemas/import.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportIntent {
    Convert,
    Attach,
    FileNote,
}

impl ImportIntent {
    pub fn as_str(&self) -> &'static str {
        match self {
            ImportIntent::Convert => "convert",
            ImportIntent::Attach => "attach",
            ImportIntent::FileNote => "file-note",
        }
    }

    pub fn from_str_exact(value: &str) -> Option<Self> {
        match value {
            "convert" => Some(ImportIntent::Convert),
            "attach" => Some(ImportIntent::Attach),
            "file-note" => Some(ImportIntent::FileNote),
            _ => None,
        }
    }

    /// Every intent, in the shared tuple's order (for Zod-style messages).
    pub const ALL: [ImportIntent; 3] = [
        ImportIntent::Convert,
        ImportIntent::Attach,
        ImportIntent::FileNote,
    ];
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// Why an import was refused (`IngestRejectionReason`, `ingest-types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestRejectionReason {
    NoFile,
    Empty,
    UnsupportedType,
    SvgNotSupported,
    TooManyPixels,
    ExtractFailed,
    LegacyOffice,
    PasswordProtected,
    UnsupportedSource,
    InvalidField,
    TextTooLong,
    ConversionFailed,
    ParentNotFound,
    VersionConflict,
}

impl IngestRejectionReason {
    /// Bun's reason string (the `REASON_TO_CODE` key).
    pub fn as_str(&self) -> &'static str {
        match self {
            IngestRejectionReason::NoFile => "no_file",
            IngestRejectionReason::Empty => "empty",
            IngestRejectionReason::UnsupportedType => "unsupported_type",
            IngestRejectionReason::SvgNotSupported => "svg_not_supported",
            IngestRejectionReason::TooManyPixels => "too_many_pixels",
            IngestRejectionReason::ExtractFailed => "extract_failed",
            IngestRejectionReason::LegacyOffice => "legacy_office",
            IngestRejectionReason::PasswordProtected => "password_protected",
            IngestRejectionReason::UnsupportedSource => "unsupported_source",
            IngestRejectionReason::InvalidField => "invalid_field",
            IngestRejectionReason::TextTooLong => "text_too_long",
            IngestRejectionReason::ConversionFailed => "conversion_failed",
            IngestRejectionReason::ParentNotFound => "parent_not_found",
            IngestRejectionReason::VersionConflict => "version_conflict",
        }
    }

    /// The machine-readable code shared with the client
    /// (`ImportErrorCode`). Every reason has the same code as its string.
    pub fn import_error_code(&self) -> &'static str {
        self.as_str()
    }
}

/// A structured ingest refusal: reason, HTTP status and user-facing
/// message (`IngestFailure`, `ingest-types.ts:109-114`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestFailure {
    pub reason: IngestRejectionReason,
    pub status: u16,
    pub message: String,
}

impl IngestFailure {
    pub fn reject(reason: IngestRejectionReason, status: u16, message: impl Into<String>) -> Self {
        IngestFailure {
            reason,
            status,
            message: message.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Warnings
// ---------------------------------------------------------------------------

/// A non-fatal import warning (`IngestWarning`, `ingest-types.ts:64-77`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestWarning {
    pub code: String,
    pub message: String,
}

impl IngestWarning {
    pub fn new(code: &str, message: &str) -> Self {
        IngestWarning {
            code: code.to_string(),
            message: message.to_string(),
        }
    }

    pub fn html_scripts_disabled() -> Self {
        IngestWarning::new(
            "html_scripts_disabled",
            "Scripts in this HTML file are disabled. Enable them on the page only if you trust the source.",
        )
    }

    pub fn lossy_conversion() -> Self {
        IngestWarning::new(
            "lossy_conversion",
            "This file was converted to an editable note. Some formatting may be lost; the original file is kept as an attachment.",
        )
    }

    pub fn extension_mismatch(detected_format: &str) -> Self {
        IngestWarning::new(
            "extension_mismatch",
            &format!(
                "The file's name does not match its contents (detected as {detected_format}). The original name is kept for reference."
            ),
        )
    }
}

// ---------------------------------------------------------------------------
// Image / media allowlists (port of shared/attachments/*-formats.ts)
// ---------------------------------------------------------------------------

/// An accepted image format (`AcceptedImageFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedImageFormat {
    pub mime: &'static str,
    pub ext: &'static str,
}

/// `ACCEPTED_IMAGE_FORMATS`, in order. SVG is deliberately absent (ADR-013).
pub const ACCEPTED_IMAGE_FORMATS: [AcceptedImageFormat; 6] = [
    AcceptedImageFormat { mime: "image/png", ext: "png" },
    AcceptedImageFormat { mime: "image/jpeg", ext: "jpg" },
    AcceptedImageFormat { mime: "image/gif", ext: "gif" },
    AcceptedImageFormat { mime: "image/webp", ext: "webp" },
    AcceptedImageFormat { mime: "image/avif", ext: "avif" },
    AcceptedImageFormat { mime: "image/bmp", ext: "bmp" },
];

pub fn accepted_image_format_for(mime: &str) -> Option<AcceptedImageFormat> {
    ACCEPTED_IMAGE_FORMATS
        .iter()
        .copied()
        .find(|format| format.mime == mime)
}

/// An accepted audio/video format (`AcceptedMediaFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedMediaFormat {
    pub mime: &'static str,
    pub ext: &'static str,
    pub media_type: &'static str,
}

/// `ACCEPTED_MEDIA_FORMATS`, in order.
pub const ACCEPTED_MEDIA_FORMATS: [AcceptedMediaFormat; 11] = [
    AcceptedMediaFormat { mime: "audio/mpeg", ext: "mp3", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/wav", ext: "wav", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/ogg", ext: "ogg", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/flac", ext: "flac", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/aac", ext: "aac", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/mp4", ext: "m4a", media_type: "audio" },
    AcceptedMediaFormat { mime: "audio/webm", ext: "weba", media_type: "audio" },
    AcceptedMediaFormat { mime: "video/mp4", ext: "mp4", media_type: "video" },
    AcceptedMediaFormat { mime: "video/webm", ext: "webm", media_type: "video" },
    AcceptedMediaFormat { mime: "video/ogg", ext: "ogv", media_type: "video" },
    AcceptedMediaFormat { mime: "video/quicktime", ext: "mov", media_type: "video" },
];

pub fn accepted_media_format_for(mime: &str) -> Option<AcceptedMediaFormat> {
    ACCEPTED_MEDIA_FORMATS
        .iter()
        .copied()
        .find(|format| format.mime == mime.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// Detection result (Bun `DetectedUpload`, detect-upload.ts:57-96)
// ---------------------------------------------------------------------------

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
        match self {
            DetectedUpload::Text { .. } => UploadKind::Text,
            DetectedUpload::Document { .. } => UploadKind::Document,
            DetectedUpload::LegacyDocument { .. } => UploadKind::LegacyDocument,
            DetectedUpload::Image { .. } => UploadKind::Image,
            DetectedUpload::Media { .. } => UploadKind::Media,
        }
    }

    /// The recorded MIME type (our allowlist's value, never the uploader's).
    pub fn mime(&self) -> &'static str {
        match self {
            DetectedUpload::Text { format, .. }
            | DetectedUpload::Document { format, .. }
            | DetectedUpload::LegacyDocument { format } => format.mime(),
            DetectedUpload::Image { format, .. } => format.mime,
            DetectedUpload::Media { format } => format.mime,
        }
    }

    /// The extension of the detected format.
    pub fn ext(&self) -> &'static str {
        match self {
            DetectedUpload::Text { format, .. }
            | DetectedUpload::Document { format, .. }
            | DetectedUpload::LegacyDocument { format } => format.ext(),
            DetectedUpload::Image { format, .. } => format.ext,
            DetectedUpload::Media { format } => format.ext,
        }
    }
}

// ---------------------------------------------------------------------------
// Ingest input (Bun `IngestFileInput`, ingest-types.ts:11-62)
// ---------------------------------------------------------------------------

/// One file handed to the ingest core.
#[derive(Debug, Clone)]
pub struct IngestFileInput {
    /// Always `file`: paste/API sources are refused before bytes are read.
    pub source_kind: String,
    pub bytes: Vec<u8>,
    pub reported_type: Option<String>,
    pub original_name: String,
    pub title: Option<String>,
    pub parent_id: Option<String>,
    pub create_page: bool,
    pub intent: Option<ImportIntent>,
    pub target_type: Option<PageType>,
    pub icon: Option<NoteIcon>,
    pub color: Option<NoteColor>,
    /// Pre-converted canonical content for browser-side targets (`rich`).
    pub content: Option<String>,
    /// Attach to an existing page through the versioned save path.
    pub attach_to_page: Option<AttachToPage>,
    /// The HTTP layer sets this so routing defaults (image → attach) apply.
    pub apply_routing_defaults: bool,
}

impl IngestFileInput {
    /// Attachment-route shape: one file, attachment only.
    pub fn attachment(bytes: Vec<u8>, reported_type: Option<String>, original_name: String) -> Self {
        IngestFileInput {
            source_kind: "file".to_string(),
            bytes,
            reported_type,
            original_name,
            title: None,
            parent_id: None,
            create_page: false,
            intent: None,
            target_type: None,
            icon: None,
            color: None,
            content: None,
            attach_to_page: None,
            apply_routing_defaults: false,
        }
    }
}

/// Existing page an `attach` ingest updates through the CAS save path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachToPage {
    pub page_id: String,
    pub expected_version: i64,
}

// ---------------------------------------------------------------------------
// Prepared descriptor (Bun `PreparedImport`, ingest-types.ts:126-184)
// ---------------------------------------------------------------------------

/// The primary attachment: the uploaded file's verbatim bytes.
#[derive(Debug, Clone)]
pub struct PreparedAttachment {
    pub id: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub kind: String,
    pub extracted_text: Option<String>,
    pub original_name: String,
    pub checksum: String,
    pub data: Vec<u8>,
}

/// An extracted image, stored under the id the pipeline allocated.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    pub id: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub original_name: String,
    pub checksum: String,
    pub data: Vec<u8>,
}

/// The page to create, or `None` for attachment-only ingest.
#[derive(Debug, Clone)]
pub struct PreparedPage {
    pub id: String,
    pub title: String,
    pub page_type: PageType,
    pub content: String,
    pub parent_id: Option<String>,
    pub icon: Option<NoteIcon>,
    pub color: Option<NoteColor>,
}

/// The provenance snapshot, present exactly when a page is created.
#[derive(Debug, Clone)]
pub struct PreparedProvenance {
    pub id: String,
    pub source_kind: String,
    pub original_name: String,
    pub byte_size: i64,
    pub checksum: String,
    pub mime_type: String,
}

/// A fully prepared, not-yet-committed import.
#[derive(Debug, Clone)]
pub struct PreparedImport {
    pub attachment: PreparedAttachment,
    pub page: Option<PreparedPage>,
    pub attach_to_page: Option<AttachToPage>,
    pub detected_format: Option<String>,
    pub intent: Option<ImportIntent>,
    pub markdown: Option<String>,
    pub images: Vec<PreparedImage>,
    pub provenance: Option<PreparedProvenance>,
    pub warnings: Vec<IngestWarning>,
    pub mime_type: String,
    pub byte_size: i64,
}

/// `prepareImport` yields a descriptor or a structured refusal.
pub type PrepareResult = Result<PreparedImport, IngestFailure>;

/// One committed item reported by the confirm path.
#[derive(Debug, Clone)]
pub struct CommittedImport {
    pub page_id: Option<String>,
    pub attachment_id: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub warnings: Vec<IngestWarning>,
}

// ---------------------------------------------------------------------------
// Dependencies (Bun `IngestDependencies`, ingest-types.ts:204-212)
// ---------------------------------------------------------------------------

/// Explicit dependencies: the worker pool that runs parses under a hard
/// deadline, the parse ceilings and the two advisory/bounding values.
#[derive(Clone)]
pub struct IngestDependencies {
    pub parser_pool: Arc<ParserWorkerPool>,
    pub limits: crate::documents::trait_api::ParseLimits,
    /// Advisory document-size threshold (defaults to the shared constant).
    pub document_size_warning_bytes: u64,
    /// Pixel ceiling for an image (defaults to the shared constant).
    pub max_image_pixels: u64,
}

impl IngestDependencies {
    pub fn new(parser_pool: Arc<ParserWorkerPool>) -> Self {
        IngestDependencies {
            parser_pool,
            limits: crate::documents::trait_api::ParseLimits::default(),
            document_size_warning_bytes: crate::core::config::DOCUMENT_SIZE_WARNING_BYTES,
            max_image_pixels: crate::core::config::PROVISIONAL_MAX_IMAGE_PIXELS,
        }
    }
}

// ---------------------------------------------------------------------------
// Shared policy values
// ---------------------------------------------------------------------------

/// Title of an imported page when the file name yields none
/// (`DEFAULT_IMPORTED_PAGE_TITLE`, `src/shared/constants/index.ts`).
pub const DEFAULT_IMPORTED_PAGE_TITLE: &str = "Untitled";

/// The only import source kind the core accepts.
pub const IMPORT_SOURCE_FILE: &str = "file";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_and_media_tables_are_the_shared_allowlists() {
        assert_eq!(accepted_image_format_for("image/png").map(|f| f.ext), Some("png"));
        assert_eq!(accepted_image_format_for("image/svg+xml"), None);
        assert_eq!(accepted_media_format_for("video/MP4").map(|f| f.ext), Some("mp4"));
        assert_eq!(accepted_media_format_for("audio/midi"), None);
    }

    #[test]
    fn intents_round_trip() {
        for intent in ImportIntent::ALL {
            assert_eq!(ImportIntent::from_str_exact(intent.as_str()), Some(intent));
        }
        assert_eq!(ImportIntent::from_str_exact("drop"), None);
    }
}
