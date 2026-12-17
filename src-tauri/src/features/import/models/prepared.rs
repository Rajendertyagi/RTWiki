//! Ingest input, prepared descriptors, committed results, dependencies and
//! shared policy values.

use crate::documents::worker::ParserWorkerPool;
use crate::features::pages::models::{NoteColor, NoteIcon, PageType};
use bytes::Bytes;
use std::sync::Arc;

use super::intent::{ImportIntent, IngestFailure, IngestWarning};

/// One file handed to the ingest core.
#[derive(Debug, Clone)]
pub struct IngestFileInput {
    /// Always `file`: paste/API sources are refused before bytes are read.
    pub source_kind: String,
    /// Shared, immutable upload bytes: cloning never copies the payload.
    pub bytes: Bytes,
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
    pub fn attachment(bytes: Bytes, reported_type: Option<String>, original_name: String) -> Self {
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
    pub data: Bytes,
}

/// An extracted image, stored under the id the pipeline allocated.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    pub id: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub original_name: String,
    pub checksum: String,
    pub data: Bytes,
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

/// Title of an imported page when the file name yields none
/// (`DEFAULT_IMPORTED_PAGE_TITLE`, `src/shared/constants/index.ts`).
pub const DEFAULT_IMPORTED_PAGE_TITLE: &str = "Untitled";

/// The only import source kind the core accepts.
pub const IMPORT_SOURCE_FILE: &str = "file";
