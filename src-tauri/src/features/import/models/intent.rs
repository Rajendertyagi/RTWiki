//! Import intents, structured refusals and non-fatal warnings.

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
