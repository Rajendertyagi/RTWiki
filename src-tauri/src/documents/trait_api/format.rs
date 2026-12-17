//! `DocumentFormat` — port of `ACCEPTED_DOCUMENT_FORMATS`
//! (`src/shared/attachments/document-formats.ts:77-185`) and the MIME
//! normaliser it shares with Bun.

use serde::{Deserialize, Serialize};

/// A document format RTWiki accepts. Serializes as its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentFormat {
  Pdf,
  Docx,
  Docm,
  Dotx,
  Dotm,
  Pptx,
  Pptm,
  Potx,
  Potm,
  Ppsx,
  Ppsm,
  Xlsx,
  Xlsm,
  Xltx,
  Xltm,
  Doc,
  Xls,
  Ppt,
  Odt,
  Odp,
  Ods,
  Odg,
  Rtf,
  Epub,
  Tex,
  Txt,
  Md,
  Html,
  Csv,
}

impl DocumentFormat {
  /// Every accepted format, in allowlist order.
  pub const ALL: [DocumentFormat; 29] = [
    DocumentFormat::Pdf,
    DocumentFormat::Docx,
    DocumentFormat::Docm,
    DocumentFormat::Dotx,
    DocumentFormat::Dotm,
    DocumentFormat::Pptx,
    DocumentFormat::Pptm,
    DocumentFormat::Potx,
    DocumentFormat::Potm,
    DocumentFormat::Ppsx,
    DocumentFormat::Ppsm,
    DocumentFormat::Xlsx,
    DocumentFormat::Xlsm,
    DocumentFormat::Xltx,
    DocumentFormat::Xltm,
    DocumentFormat::Doc,
    DocumentFormat::Xls,
    DocumentFormat::Ppt,
    DocumentFormat::Odt,
    DocumentFormat::Odp,
    DocumentFormat::Ods,
    DocumentFormat::Odg,
    DocumentFormat::Rtf,
    DocumentFormat::Epub,
    DocumentFormat::Tex,
    DocumentFormat::Txt,
    DocumentFormat::Md,
    DocumentFormat::Html,
    DocumentFormat::Csv,
  ];

  /// The extension used when offering the file for download.
  pub fn ext(&self) -> &'static str {
    match self {
      DocumentFormat::Pdf => "pdf",
      DocumentFormat::Docx => "docx",
      DocumentFormat::Docm => "docm",
      DocumentFormat::Dotx => "dotx",
      DocumentFormat::Dotm => "dotm",
      DocumentFormat::Pptx => "pptx",
      DocumentFormat::Pptm => "pptm",
      DocumentFormat::Potx => "potx",
      DocumentFormat::Potm => "potm",
      DocumentFormat::Ppsx => "ppsx",
      DocumentFormat::Ppsm => "ppsm",
      DocumentFormat::Xlsx => "xlsx",
      DocumentFormat::Xlsm => "xlsm",
      DocumentFormat::Xltx => "xltx",
      DocumentFormat::Xltm => "xltm",
      DocumentFormat::Doc => "doc",
      DocumentFormat::Xls => "xls",
      DocumentFormat::Ppt => "ppt",
      DocumentFormat::Odt => "odt",
      DocumentFormat::Odp => "odp",
      DocumentFormat::Ods => "ods",
      DocumentFormat::Odg => "odg",
      DocumentFormat::Rtf => "rtf",
      DocumentFormat::Epub => "epub",
      DocumentFormat::Tex => "tex",
      DocumentFormat::Txt => "txt",
      DocumentFormat::Md => "md",
      DocumentFormat::Html => "html",
      DocumentFormat::Csv => "csv",
    }
  }

  /// The only MIME type recorded and served for this format.
  pub fn mime(&self) -> &'static str {
    match self {
      DocumentFormat::Pdf => "application/pdf",
      DocumentFormat::Docx => {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
      }
      DocumentFormat::Docm => "application/vnd.ms-word.document.macroEnabled.12",
      DocumentFormat::Dotx => {
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template"
      }
      DocumentFormat::Dotm => "application/vnd.ms-word.template.macroEnabled.12",
      DocumentFormat::Pptx => {
        "application/vnd.openxmlformats-officedocument.presentationml.presentation"
      }
      DocumentFormat::Pptm => "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
      DocumentFormat::Potx => {
        "application/vnd.openxmlformats-officedocument.presentationml.template"
      }
      DocumentFormat::Potm => "application/vnd.ms-powerpoint.template.macroEnabled.12",
      DocumentFormat::Ppsx => {
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow"
      }
      DocumentFormat::Ppsm => "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
      DocumentFormat::Xlsx => {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
      }
      DocumentFormat::Xlsm => "application/vnd.ms-excel.sheet.macroEnabled.12",
      DocumentFormat::Xltx => {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template"
      }
      DocumentFormat::Xltm => "application/vnd.ms-excel.template.macroEnabled.12",
      DocumentFormat::Doc => "application/msword",
      DocumentFormat::Xls => "application/vnd.ms-excel",
      DocumentFormat::Ppt => "application/vnd.ms-powerpoint",
      DocumentFormat::Odt => "application/vnd.oasis.opendocument.text",
      DocumentFormat::Odp => "application/vnd.oasis.opendocument.presentation",
      DocumentFormat::Ods => "application/vnd.oasis.opendocument.spreadsheet",
      DocumentFormat::Odg => "application/vnd.oasis.opendocument.graphics",
      DocumentFormat::Rtf => "application/rtf",
      DocumentFormat::Epub => "application/epub+zip",
      DocumentFormat::Tex => "application/x-tex",
      DocumentFormat::Txt => "text/plain",
      DocumentFormat::Md => "text/markdown",
      DocumentFormat::Html => "text/html",
      DocumentFormat::Csv => "text/csv",
    }
  }

  /// True when the bytes cannot identify this format, so the reported type
  /// is the only signal (txt/md/html/csv).
  pub fn signatureless(&self) -> bool {
    matches!(
      self,
      DocumentFormat::Txt
        | DocumentFormat::Md
        | DocumentFormat::Html
        | DocumentFormat::Csv
    )
  }

  /// Legacy binary Office (OLE/CFB): stored view-only, never served inline,
  /// never converted (Track A2, ADR-044).
  pub fn is_legacy_office(&self) -> bool {
    matches!(
      self,
      DocumentFormat::Doc | DocumentFormat::Xls | DocumentFormat::Ppt
    )
  }

  /// Resolve a bare format key (`pdf`, `docx`, …), case-insensitively.
  pub fn from_ext(ext: &str) -> Option<DocumentFormat> {
    let lower = ext.to_ascii_lowercase();
    DocumentFormat::ALL.iter().copied().find(|f| f.ext() == lower)
  }

  /// Resolve a media type, normalising parameters and case exactly as Bun's
  /// `normaliseMimeType` (`document-formats.ts:288-292`).
  pub fn from_mime(mime: &str) -> Option<DocumentFormat> {
    let normalised = normalise_mime_type(mime)?;
    DocumentFormat::ALL
      .iter()
      .copied()
      .find(|f| normalise_mime_type(f.mime()).as_deref() == Some(normalised.as_str()))
  }

  /// The signature-less format a reported type maps to, or `None`. Only ever
  /// consulted for bytes no container detection claimed.
  pub fn signatureless_for_mime(mime: &str) -> Option<DocumentFormat> {
    DocumentFormat::from_mime(mime).filter(|f| f.signatureless())
  }
}

/// Port of `normaliseMimeType`: strip parameters, trim, lowercase.
pub fn normalise_mime_type(mime: &str) -> Option<String> {
  let trimmed = mime.split(';').next().unwrap_or("").trim().to_lowercase();
  if trimmed.is_empty() {
    None
  } else {
    Some(trimmed)
  }
}
