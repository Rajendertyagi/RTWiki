//! Preparing one import (`prepareImport`) and the name helpers it uses.

use crate::core::config;
use crate::documents::trait_api::ExtractionWants;
use crate::features::attachments::models::MAX_STORED_NAME_CHARS;
use crate::features::import::models::{
  DetectedUpload, ImportIntent, IngestDependencies, IngestFailure, IngestFileInput,
  IngestRejectionReason, IngestWarning, PrepareResult, PreparedAttachment, PreparedImage,
  PreparedImport, PreparedPage, PreparedProvenance, UploadKind, UploadShape,
  DEFAULT_IMPORTED_PAGE_TITLE, IMPORT_SOURCE_FILE,
};
use crate::features::pages::diagrams::parse_rich_content;
use crate::features::pages::models::{js_trim, PageType};
use std::collections::HashMap;

use super::bytes::checksum_of;
use super::content::{
  conversion_failed, document_to_markdown, effective_reported_type, imported_note_title,
  serialize_code_content, serialize_file_content, serialize_html_content_import,
  serialize_markdown_content, CONVERSION_FAILED_MESSAGE,
};
use super::csv::csv_to_markdown;
use super::detect::{classify_upload, resolve_upload};
use super::formats::{route_import, source_code_language_for};

/// Validates, detects and converts one file into a descriptor ready to
/// commit (`prepareImport`, `ingest-file.ts:174-512`). No database access.
pub async fn prepare_import(input: &IngestFileInput, deps: &IngestDependencies) -> PrepareResult {
  if input.source_kind != IMPORT_SOURCE_FILE {
    return Err(IngestFailure::reject(
      IngestRejectionReason::UnsupportedSource,
      400,
      "This import source is not supported.",
    ));
  }
  if input.bytes.is_empty() {
    return Err(IngestFailure::reject(
      IngestRejectionReason::Empty,
      400,
      "That file is empty.",
    ));
  }
  if js_trim(&input.original_name).is_empty() {
    return Err(IngestFailure::reject(
      IngestRejectionReason::InvalidField,
      400,
      "A file name is required.",
    ));
  }

  let reported_type = effective_reported_type(&input.original_name, input.reported_type.as_deref());
  // Detection is split so the parse knows what the consumer will use.
  // The blocking stage also computes the checksum and the CSV table.
  // `input.bytes` is a shared buffer, so this hands the blocking stage a
  // refcount instead of a copy of the whole file.
  let classification = classify_upload(&input.bytes, reported_type.as_deref(), deps).await?;
  let checksum = classification.checksum;
  let csv_table = classification.csv_table;
  let search_text = classification.search_text;
  let classified = &classification.upload;

  let explicit_intent = input.intent;
  let route = route_import(
    classified,
    &input.original_name,
    explicit_intent,
    input.target_type,
  );
  let mut intent = explicit_intent.unwrap_or(if input.create_page {
    ImportIntent::Convert
  } else {
    ImportIntent::Attach
  });
  if explicit_intent.is_none() && input.apply_routing_defaults {
    intent = route.intent;
  }
  let target_type: Option<PageType> = match intent {
    ImportIntent::Attach => None,
    ImportIntent::FileNote => Some(PageType::File),
    ImportIntent::Convert => Some(route.target_type.unwrap_or(PageType::Markdown)),
  };
  let create_page = intent != ImportIntent::Attach;

  // What the conversion below will actually use decides how much work the
  // parser does: an attachment-only ingest needs search text only.
  let needs_markdown = create_page
    && (target_type == Some(PageType::Markdown)
      || target_type == Some(PageType::Rich)
      || (matches!(target_type, Some(PageType::Html) | Some(PageType::Code))
        && classified.kind() != UploadKind::Text));
  let wants = ExtractionWants {
    markdown: needs_markdown,
    images: create_page,
  };
  let mut detected = resolve_upload(classification.upload, &input.bytes, wants, deps).await?;

  let kind = detected.kind();
  if intent == ImportIntent::Convert && (kind == UploadKind::Image || kind == UploadKind::Media) {
    return Err(IngestFailure::reject(
      IngestRejectionReason::ConversionFailed,
      422,
      "Images and media cannot become a note. Choose Document or attachment instead.",
    ));
  }

  // Signature-less text past the cap: refuse on the page path rather than
  // silently dropping the tail; the attachment path stores every byte and
  // caps only search text.
  if create_page && kind == UploadKind::Text {
    if let DetectedUpload::Text { truncated, .. } = &detected {
      if *truncated {
        return Err(IngestFailure::reject(
                    IngestRejectionReason::TextTooLong,
                    413,
                    format!(
                        "This note's text is longer than the {} character limit. Split it into smaller notes, or import it as a file attachment instead.",
                        format_thousands(deps.limits.max_text_source_chars as u64)
                    ),
                ));
      }
    }
  }

  if needs_markdown && kind == UploadKind::LegacyDocument {
    return Err(IngestFailure::reject(
      IngestRejectionReason::ConversionFailed,
      422,
      CONVERSION_FAILED_MESSAGE,
    ));
  }

  // Conversion. Images extracted from a document get ids before the write
  // lock so the descriptor (and any Markdown that could reference them)
  // is complete.
  let mut markdown: Option<String> = None;
  let mut conversion_warnings: Vec<IngestWarning> = Vec::new();
  // Images are moved out of the detection result, never cloned: the parser
  // already produced them and the descriptor below is their only consumer.
  let mut extracted_images: Vec<crate::documents::trait_api::ExtractedImage> = Vec::new();
  if let DetectedUpload::Document { extracted, .. } = &mut detected {
    if create_page {
      extracted_images = std::mem::take(&mut extracted.images);
    }
  }
  let mut image_ids: HashMap<usize, String> = HashMap::new();
  for index in 0..extracted_images.len() {
    image_ids.insert(index, uuid::Uuid::new_v4().to_string());
  }
  if needs_markdown {
    if let DetectedUpload::Text {
      format, raw_text, ..
    } = &detected
    {
      if format.ext() == "csv" {
        let (converted, warnings) = csv_table.unwrap_or_else(|| csv_to_markdown(raw_text));
        markdown = Some(converted);
        conversion_warnings = warnings;
      } else {
        let (converted, warnings) = document_to_markdown(&detected)?;
        markdown = Some(converted);
        conversion_warnings = warnings;
      }
    } else {
      let (converted, warnings) = document_to_markdown(&detected)?;
      markdown = Some(converted);
      conversion_warnings = warnings;
    }
  }

  let mut warnings: Vec<IngestWarning> = route.warnings.clone();
  warnings.extend(conversion_warnings);
  let needs_lossy_warning = intent == ImportIntent::Convert && kind == UploadKind::Document;
  if needs_lossy_warning && !warnings.iter().any(|w| w.code == "lossy_conversion") {
    warnings.push(IngestWarning::lossy_conversion());
  }
  if !needs_lossy_warning {
    warnings.retain(|w| w.code != "lossy_conversion");
  }
  if kind == UploadKind::Document
    && config::exceeds_document_size_warning(
      input.bytes.len() as u64,
      deps.document_size_warning_bytes,
    )
    && !warnings.iter().any(|w| w.code == "document_size_warning")
  {
    warnings.push(IngestWarning::new(
      "document_size_warning",
      config::DOCUMENT_SIZE_WARNING_MESSAGE,
    ));
  }

  let attachment_id = uuid::Uuid::new_v4().to_string();
  let page_id = if create_page {
    Some(uuid::Uuid::new_v4().to_string())
  } else {
    None
  };
  let original_name =
    normalise_original_name(&input.original_name).unwrap_or_else(|| "import".to_string());
  let extracted_text: Option<String> = match kind {
    UploadKind::Document => match &detected {
      DetectedUpload::Document { extracted, .. } => Some(extracted.text.clone()),
      _ => None,
    },
    UploadKind::Text => search_text,
    // Stored view-only with no extracted text (Track A2).
    UploadKind::LegacyDocument => Some(String::new()),
    UploadKind::Image | UploadKind::Media => None,
  };

  let mut images: Vec<PreparedImage> = Vec::new();
  for (index, (image, checksum)) in checksum_images(extracted_images)
    .await?
    .into_iter()
    .enumerate()
  {
    let id = image_ids
      .get(&index)
      .cloned()
      .ok_or_else(conversion_failed)?;
    let byte_size = image.bytes.len() as i64;
    images.push(PreparedImage {
      id,
      mime_type: image.mime_type,
      byte_size,
      original_name: image.name,
      checksum,
      // Zero-copy: the extracted `Vec<u8>` becomes a shared `Bytes`.
      data: image.bytes.into(),
    });
  }

  let title_candidate = input
    .title
    .clone()
    .or_else(|| Some(imported_note_title(&input.original_name)))
    .filter(|title| !title.is_empty())
    .unwrap_or_else(|| DEFAULT_IMPORTED_PAGE_TITLE.to_string());

  let mut page: Option<PreparedPage> = None;
  if let (Some(page_id), Some(target_type)) = (page_id.as_ref(), target_type) {
    let content = match target_type {
            PageType::Markdown => serialize_markdown_content(markdown.as_deref().unwrap_or("")),
            PageType::Html => {
                let source = match &detected {
                    DetectedUpload::Text { raw_text, .. } => raw_text.clone(),
                    _ => markdown.clone().unwrap_or_default(),
                };
                serialize_html_content_import(&source)
            }
            PageType::Code => {
                let source = match &detected {
                    DetectedUpload::Text { raw_text, .. } => raw_text.clone(),
                    _ => markdown.clone().unwrap_or_default(),
                };
                let language = source_code_language_for(&input.original_name)
                    .unwrap_or_else(|| "plaintext".to_string());
                serialize_code_content(&language, &source)
            }
            PageType::File => serialize_file_content(
                &format!("/api/attachments/{attachment_id}"),
                &original_name,
                detected.mime(),
            ),
            PageType::Rich => match &input.content {
                Some(content) => {
                    parse_rich_content(content).map_err(|error| {
                        IngestFailure::reject(IngestRejectionReason::ConversionFailed, 422, error)
                    })?;
                    content.clone()
                }
                None => serialize_markdown_content(markdown.as_deref().unwrap_or("")),
            },
            PageType::Diagram | PageType::Render => {
                return Err(IngestFailure::reject(
                    IngestRejectionReason::ConversionFailed,
                    422,
                    format!(
                        "Files cannot be converted to {} notes. Choose Markdown, Rich Note, HTML, Code Note, or Document instead.",
                        target_type.as_str()
                    ),
                ))
            }
        };
    page = Some(PreparedPage {
      id: page_id.clone(),
      title: title_candidate,
      page_type: target_type,
      content,
      parent_id: input.parent_id.clone(),
      icon: input.icon,
      color: input.color,
    });
  }

  let provenance = page.as_ref().map(|_| PreparedProvenance {
    id: uuid::Uuid::new_v4().to_string(),
    source_kind: "file".to_string(),
    original_name: original_name.clone(),
    byte_size: input.bytes.len() as i64,
    checksum: checksum.clone(),
    mime_type: detected.mime().to_string(),
  });

  Ok(PreparedImport {
    attachment: PreparedAttachment {
      id: attachment_id,
      mime_type: detected.mime().to_string(),
      byte_size: input.bytes.len() as i64,
      kind: match kind {
        UploadKind::Image => "image".to_string(),
        UploadKind::Media => "media".to_string(),
        _ => "document".to_string(),
      },
      extracted_text,
      original_name,
      checksum,
      data: input.bytes.clone(),
    },
    page,
    attach_to_page: input.attach_to_page.clone(),
    detected_format: Some(detected.mime().to_string()),
    intent: Some(intent),
    markdown,
    images,
    provenance,
    warnings,
    mime_type: detected.mime().to_string(),
    byte_size: input.bytes.len() as i64,
  })
}

/// SHA-256 for every extracted image in ONE blocking job: hashing a
/// document's images is CPU work and must not run on an async worker. The
/// images come back alongside their checksums so the caller keeps ownership
/// of the bytes without copying them.
async fn checksum_images(
  images: Vec<crate::documents::trait_api::ExtractedImage>,
) -> Result<Vec<(crate::documents::trait_api::ExtractedImage, String)>, IngestFailure> {
  if images.is_empty() {
    return Ok(Vec::new());
  }
  tokio::task::spawn_blocking(move || {
    images
      .into_iter()
      .map(|image| {
        let checksum = checksum_of(&image.bytes);
        (image, checksum)
      })
      .collect()
  })
  .await
  .map_err(|_| conversion_failed())
}

/// `100000` -> `"100,000"` (JS `toLocaleString('en-US')` for integers).
fn format_thousands(value: u64) -> String {
  let digits = value.to_string();
  let mut out = String::new();
  for (index, ch) in digits.chars().enumerate() {
    if index > 0 && (digits.len() - index).is_multiple_of(3) {
      out.push(',');
    }
    out.push(ch);
  }
  out
}

/// Cleans an uploader-supplied name down to safe display data
/// (`normaliseOriginalName`, `attachment-repository.ts:364-376`). It is data,
/// never a path: separators and control characters are dropped, not escaped.
pub fn normalise_original_name(raw: &str) -> Option<String> {
  let mut cleaned = String::new();
  for ch in raw.chars() {
    let code = ch as u32;
    if code <= 0x1f || code == 0x7f {
      continue;
    }
    if ch == '/' || ch == '\\' {
      continue;
    }
    cleaned.push(ch);
  }
  let trimmed = js_trim(&cleaned);
  if trimmed.is_empty() {
    return None;
  }
  let units: Vec<u16> = trimmed.encode_utf16().take(MAX_STORED_NAME_CHARS).collect();
  Some(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::documents::trait_api::ExtractedImage;

  /// The checksums computed in the blocking job must equal the inline
  /// hashes, and the images must come back unchanged and in order.
  #[tokio::test]
  async fn offloaded_image_checksums_equal_the_inline_hash() {
    let images = vec![
      ExtractedImage {
        name: "a.png".to_string(),
        mime_type: "image/png".to_string(),
        bytes: b"first image".to_vec(),
        alt_text: None,
      },
      ExtractedImage {
        name: "b.jpg".to_string(),
        mime_type: "image/jpeg".to_string(),
        bytes: b"second image".to_vec(),
        alt_text: Some("alt".to_string()),
      },
    ];
    let expected: Vec<String> = images
      .iter()
      .map(|image| checksum_of(&image.bytes))
      .collect();
    let hashed = checksum_images(images.clone()).await.expect("hashed");
    let (returned, actual): (Vec<ExtractedImage>, Vec<String>) = hashed.into_iter().unzip();
    assert_eq!(actual, expected);
    assert_eq!(returned, images, "images come back unchanged and in order");
  }
}
