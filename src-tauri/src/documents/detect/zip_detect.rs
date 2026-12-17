//! ZIP classification: ODF/EPUB/OOXML identity, structural fallbacks and the
//! reported-type hint.

use crate::documents::trait_api::{DocumentFormat, DocumentParseError, ParseLimits};

use super::zip::{
  read_zip_entry_bounded, scan_zip_central_directory, CONTENT_TYPES_READ_CAP, MIMETYPE_READ_CAP,
};
use super::DetectedDocument;

pub(super) fn detect_zip(
  bytes: &[u8],
  reported_type: Option<&str>,
  limits: &ParseLimits,
) -> Result<DetectedDocument, DocumentParseError> {
  // Limits first: a bomb is refused before classification, exactly as the
  // parser-side ceilings refuse it in Bun (document-detect.ts:242-246).
  let entries = scan_zip_central_directory(bytes, limits)?;

  // ODF/EPUB carry their identity in the `mimetype` entry.
  if let Some(mimetype_entry) = entries.iter().find(|e| e.name == "mimetype") {
    if let Some(raw) = read_zip_entry_bounded(bytes, mimetype_entry, MIMETYPE_READ_CAP) {
      let mime = String::from_utf8_lossy(&raw)
        .trim()
        .trim_end_matches('\0')
        .trim()
        .to_string();
      let format = match mime.as_str() {
        "application/vnd.oasis.opendocument.text" => Some(DocumentFormat::Odt),
        "application/vnd.oasis.opendocument.presentation" => Some(DocumentFormat::Odp),
        "application/vnd.oasis.opendocument.spreadsheet" => Some(DocumentFormat::Ods),
        "application/vnd.oasis.opendocument.graphics" => Some(DocumentFormat::Odg),
        "application/epub+zip" => Some(DocumentFormat::Epub),
        _ => None,
      };
      if let Some(format) = format {
        return Ok(DetectedDocument::Container { format });
      }
    }
  }

  // OOXML carries its identity in [Content_Types].xml.
  if let Some(ct_entry) = entries.iter().find(|e| e.name == "[Content_Types].xml") {
    if let Some(raw) = read_zip_entry_bounded(bytes, ct_entry, CONTENT_TYPES_READ_CAP) {
      let text = String::from_utf8_lossy(&raw);
      if let Some(format) = ooxml_format_from_content_types(&text) {
        return Ok(DetectedDocument::Container { format });
      }
    }
  }

  // Structural fallback on well-known part names.
  let has = |name: &str| entries.iter().any(|e| e.name == name);
  if has("word/document.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Docx,
    });
  }
  if has("xl/workbook.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Xlsx,
    });
  }
  if has("ppt/presentation.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Pptx,
    });
  }

  // Bun's reported-type hint for containers file-type could not name
  // (document-detect.ts:468-478): a non-signature-less reported format plus
  // container magic (already established) classifies the bytes; the parser
  // then refuses malformed content as extract_failed/malformed.
  if let Some(format) = reported_type.and_then(DocumentFormat::from_mime) {
    if !format.signatureless() {
      return Ok(DetectedDocument::Container { format });
    }
  }

  // A ZIP that is none of the above: Bun's parser throws, the magic check
  // (document-detect.ts:312) makes it a recognised-container refusal, not
  // unsupported_type.
  Err(DocumentParseError::malformed())
}

fn ooxml_format_from_content_types(text: &str) -> Option<DocumentFormat> {
  // Most specific first; the strings are mutually exclusive in practice.
  const TABLE: &[(&str, DocumentFormat)] = &[
    (
      "application/vnd.ms-word.document.macroEnabled.main",
      DocumentFormat::Docm,
    ),
    (
      "application/vnd.ms-word.template.macroEnabled.main",
      DocumentFormat::Dotm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main",
      DocumentFormat::Docx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main",
      DocumentFormat::Dotx,
    ),
    (
      "application/vnd.ms-excel.sheet.macroEnabled.main",
      DocumentFormat::Xlsm,
    ),
    (
      "application/vnd.ms-excel.template.macroEnabled.main",
      DocumentFormat::Xltm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main",
      DocumentFormat::Xlsx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main",
      DocumentFormat::Xltx,
    ),
    (
      "application/vnd.ms-powerpoint.presentation.macroEnabled.main",
      DocumentFormat::Pptm,
    ),
    (
      "application/vnd.ms-powerpoint.template.macroEnabled.main",
      DocumentFormat::Potm,
    ),
    (
      "application/vnd.ms-powerpoint.slideshow.macroEnabled.main",
      DocumentFormat::Ppsm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.presentation.main",
      DocumentFormat::Pptx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.template.main",
      DocumentFormat::Potx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main",
      DocumentFormat::Ppsx,
    ),
  ];
  TABLE
    .iter()
    .find(|(needle, _)| text.contains(needle))
    .map(|(_, format)| *format)
}

#[cfg(test)]
mod tests {
  use super::super::detect_document;
  use super::super::zip::tests::{build_zip, CONTENT_TYPES_DOCM};
  use super::super::DetectedDocument;
  use crate::documents::trait_api::{
    DocumentFormat, DocumentParseError, ParseLimits, RefusalDetail,
  };

  const CONTENT_TYPES_DOCX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>";
  const CONTENT_TYPES_XLSX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/></Types>";
  const CONTENT_TYPES_PPTX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/></Types>";

  fn limits() -> ParseLimits {
    ParseLimits::default()
  }

  #[test]
  fn detects_ooxml_variants_from_content_types() {
    let docx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_DOCX),
      ("word/document.xml", b"<w:document/>"),
    ]);
    assert_eq!(
      detect_document(&docx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Docx
      }
    );
    let xlsx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_XLSX),
      ("xl/workbook.xml", b"<workbook/>"),
    ]);
    assert_eq!(
      detect_document(&xlsx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Xlsx
      }
    );
    let pptx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_PPTX),
      ("ppt/presentation.xml", b"<p:presentation/>"),
    ]);
    assert_eq!(
      detect_document(&pptx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Pptx
      }
    );
    let docm = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_DOCM),
      ("word/document.xml", b"<w:document/>"),
    ]);
    assert_eq!(
      detect_document(&docm, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Docm
      }
    );
  }

  #[test]
  fn detects_every_ooxml_variant_label_not_just_dispatch() {
    // Exact label per content type: a docm must not be reported as docx and
    // an xlsm must not be reported as xlsx (the macro bit changes the stored
    // format), for documents, templates and slideshows alike.
    let cases: &[(&str, DocumentFormat)] = &[
      (
        "application/vnd.ms-word.document.macroEnabled.main+xml",
        DocumentFormat::Docm,
      ),
      (
        "application/vnd.ms-word.template.macroEnabled.main+xml",
        DocumentFormat::Dotm,
      ),
      (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        DocumentFormat::Docx,
      ),
      (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
        DocumentFormat::Dotx,
      ),
      (
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
        DocumentFormat::Xlsm,
      ),
      (
        "application/vnd.ms-excel.template.macroEnabled.main+xml",
        DocumentFormat::Xltm,
      ),
      (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        DocumentFormat::Xlsx,
      ),
      (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
        DocumentFormat::Xltx,
      ),
      (
        "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
        DocumentFormat::Pptm,
      ),
      (
        "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
        DocumentFormat::Potm,
      ),
      (
        "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml",
        DocumentFormat::Ppsm,
      ),
      (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
        DocumentFormat::Pptx,
      ),
      (
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
        DocumentFormat::Potx,
      ),
      (
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
        DocumentFormat::Ppsx,
      ),
    ];
    for (content_type, expected) in cases {
      let xml = format!(
        "<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/doc.xml\" ContentType=\"{content_type}\"/></Types>"
      );
      let zip = build_zip(&[("[Content_Types].xml", xml.as_bytes())]);
      assert_eq!(
        detect_document(&zip, None, &limits()).unwrap(),
        DetectedDocument::Container { format: *expected },
        "{content_type}"
      );
    }
  }

  #[test]
  fn detects_odf_and_epub_from_mimetype_entry() {
    let odt = build_zip(&[
      ("mimetype", b"application/vnd.oasis.opendocument.text"),
      ("content.xml", b"<office:document-content/>"),
    ]);
    assert_eq!(
      detect_document(&odt, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Odt
      }
    );
    let epub = build_zip(&[
      ("mimetype", b"application/epub+zip"),
      ("META-INF/container.xml", b"<container/>"),
    ]);
    assert_eq!(
      detect_document(&epub, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Epub
      }
    );
  }

  #[test]
  fn generic_zip_without_hint_is_malformed_not_unsupported() {
    let zip = build_zip(&[("hello.txt", b"hi")]);
    let err = detect_document(&zip, Some("application/zip"), &limits()).unwrap_err();
    assert_eq!(err, DocumentParseError::malformed());
    // With a container hint from the reported type, Bun classifies it as
    // that container and lets the parser refuse the content.
    let detected = detect_document(
      &zip,
      Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
      &limits(),
    )
    .unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Docx
      }
    );
  }

  #[test]
  fn signatureless_text_requires_reported_type_and_plausible_text() {
    let detected = detect_document(b"hello\nworld\n", Some("text/plain"), &limits()).unwrap();
    match detected {
      DetectedDocument::SignaturelessText {
        format,
        raw_text,
        truncated,
      } => {
        assert_eq!(format, DocumentFormat::Txt);
        assert_eq!(raw_text, "hello\nworld\n");
        assert!(!truncated);
      }
      other => panic!("expected signatureless text, got {other:?}"),
    }
    // No reported type -> unsupported (bytes alone cannot name txt).
    assert_eq!(
      detect_document(b"hello\n", None, &limits()).unwrap_err(),
      DocumentParseError::UnsupportedType
    );
    // Binary bytes with a text reported type -> unsupported.
    assert_eq!(
      detect_document(&[0u8, 159, 146, 150, 0, 1], Some("text/plain"), &limits()).unwrap_err(),
      DocumentParseError::UnsupportedType
    );
    // A PDF renamed .txt is still a PDF (bytes outrank the reported type).
    let detected = detect_document(b"%PDF-1.4 x", Some("text/plain"), &limits()).unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Pdf
      }
    );
  }

  #[test]
  fn empty_and_oversized_inputs_refuse() {
    assert_eq!(
      detect_document(b"", Some("text/plain"), &limits()).unwrap_err(),
      DocumentParseError::Empty
    );
    let mut small = limits();
    small.max_input_bytes = 4;
    let err = detect_document(b"12345", Some("text/plain"), &small).unwrap_err();
    assert_eq!(err.refusal_detail(), Some(RefusalDetail::LimitExceeded));
  }
}
