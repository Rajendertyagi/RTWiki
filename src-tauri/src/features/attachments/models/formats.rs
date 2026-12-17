//! Document-format read-path slice of `document-formats.ts`, plus the
//! import provenance record the read functions in `repo.rs` return.

/// Longest stored display name, in UTF-16 units (`normaliseOriginalName`'s
/// 120-character cap, `attachment-repository.ts:375`).
pub const MAX_STORED_NAME_CHARS: usize = 120;

/// A document format RTWiki accepts: the only type recorded and served
/// for it, the extension used when offering it for download, and whether
/// its bytes cannot identify it (signature-less).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedDocumentFormat {
  pub mime: &'static str,
  pub ext: &'static str,
  pub signatureless: bool,
}

/// Formats accepted for document attachment, in Bun's list order
/// (`ACCEPTED_DOCUMENT_FORMATS`, `document-formats.ts:77-185`).
pub const ACCEPTED_DOCUMENT_FORMATS: &[AcceptedDocumentFormat] = &[
  AcceptedDocumentFormat {
    mime: "application/pdf",
    ext: "pdf",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ext: "docx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-word.document.macroEnabled.12",
    ext: "docm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    ext: "dotx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-word.template.macroEnabled.12",
    ext: "dotm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ext: "pptx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
    ext: "pptm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.template",
    ext: "potx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.template.macroEnabled.12",
    ext: "potm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
    ext: "ppsx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
    ext: "ppsm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ext: "xlsx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-excel.sheet.macroEnabled.12",
    ext: "xlsm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
    ext: "xltx",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-excel.template.macroEnabled.12",
    ext: "xltm",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/msword",
    ext: "doc",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-excel",
    ext: "xls",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.ms-powerpoint",
    ext: "ppt",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.text",
    ext: "odt",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.presentation",
    ext: "odp",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.spreadsheet",
    ext: "ods",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/vnd.oasis.opendocument.graphics",
    ext: "odg",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/rtf",
    ext: "rtf",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/epub+zip",
    ext: "epub",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "application/x-tex",
    ext: "tex",
    signatureless: false,
  },
  AcceptedDocumentFormat {
    mime: "text/plain",
    ext: "txt",
    signatureless: true,
  },
  AcceptedDocumentFormat {
    mime: "text/markdown",
    ext: "md",
    signatureless: true,
  },
  AcceptedDocumentFormat {
    mime: "text/html",
    ext: "html",
    signatureless: true,
  },
  AcceptedDocumentFormat {
    mime: "text/csv",
    ext: "csv",
    signatureless: true,
  },
];

/// The legacy binary Office MIME types (Track A2): stored and previewed
/// view-only in a File Note, but never served inline on `/view`.
pub const LEGACY_OFFICE_MIME_TYPES: [&str; 3] = [
  "application/msword",
  "application/vnd.ms-excel",
  "application/vnd.ms-powerpoint",
];

/// Strips parameters from a media type, lowercased (`normaliseMimeType`):
/// `text/plain;charset=utf-8` reads as `text/plain`.
pub fn normalise_mime_type(mime: Option<&str>) -> Option<String> {
  let mime = mime?;
  let trimmed = mime.split(';').next().unwrap_or("").trim().to_lowercase();
  if trimmed.is_empty() {
    None
  } else {
    Some(trimmed)
  }
}

/// A type RTWiki accepts as a document, or `None` (`acceptedDocumentFormatFor`).
pub fn accepted_document_format_for(mime: Option<&str>) -> Option<AcceptedDocumentFormat> {
  let normalised = normalise_mime_type(mime)?;
  ACCEPTED_DOCUMENT_FORMATS
    .iter()
    .copied()
    .find(|format| normalise_mime_type(Some(format.mime)).as_deref() == Some(normalised.as_str()))
}

/// Whether a MIME type is a legacy binary Office format
/// (`isLegacyOfficeMimeType`).
pub fn is_legacy_office_mime_type(mime: Option<&str>) -> bool {
  match normalise_mime_type(mime) {
    Some(normalised) => LEGACY_OFFICE_MIME_TYPES.contains(&normalised.as_str()),
    None => false,
  }
}

/// Whether a document's bytes may be handed back to a browser inline
/// (`isServableDocument`, `attachment-routes.ts:780-783`): an accepted
/// format that is neither signature-less nor legacy binary Office.
pub fn is_servable_document(mime: &str) -> bool {
  match accepted_document_format_for(Some(mime)) {
    Some(format) => !format.signatureless && !is_legacy_office_mime_type(Some(mime)),
    None => false,
  }
}

/// Import provenance: a snapshot of the import event, stored in its own
/// table with no foreign key to `pages` (ADR-024 §4). The write path is
/// Phase 7; the read functions live in `repo.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSourceRecord {
  pub id: String,
  pub page_id: String,
  pub attachment_id: String,
  pub source_kind: String,
  pub original_name: String,
  pub byte_size: i64,
  pub checksum: String,
  pub mime_type: String,
  pub created_at: String,
}
