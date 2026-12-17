//! `DocumentParser` implementation over anydoc.

use crate::documents::trait_api::{
  DocumentFormat, DocumentMetadata, DocumentParseError, DocumentParser, ExtractedDocument,
  ExtractedImage, ExtractionWants, ExtractionWarning, ParseLimits, RefusalDetail,
  SearchTextFlattener,
};
use std::collections::HashMap;

use super::facts::{alt_text_for, collect_block_facts, WalkFacts};
use super::markdown::{plain_text_blocks, sanitize_markdown_links};
use super::ACCEPTED_IMAGE_MIMES;

pub struct AnydocParser;

fn anydoc_format(format: DocumentFormat) -> Option<anydoc::Format> {
  Some(match format {
    DocumentFormat::Docx | DocumentFormat::Docm | DocumentFormat::Dotx | DocumentFormat::Dotm => {
      anydoc::Format::Docx
    }
    DocumentFormat::Xlsx | DocumentFormat::Xlsm | DocumentFormat::Xltx | DocumentFormat::Xltm => {
      anydoc::Format::Excel
    }
    DocumentFormat::Pptx
    | DocumentFormat::Pptm
    | DocumentFormat::Potx
    | DocumentFormat::Potm
    | DocumentFormat::Ppsx
    | DocumentFormat::Ppsm => anydoc::Format::Pptx,
    DocumentFormat::Odt => anydoc::Format::Odt,
    DocumentFormat::Ods => anydoc::Format::Ods,
    DocumentFormat::Odp => anydoc::Format::Odp,
    DocumentFormat::Rtf => anydoc::Format::Rtf,
    DocumentFormat::Epub => anydoc::Format::Epub,
    _ => return None,
  })
}

pub(super) fn map_error(err: anydoc::ConvertError) -> DocumentParseError {
  match err {
    anydoc::ConvertError::Encrypted => DocumentParseError::PasswordProtected,
    anydoc::ConvertError::ResourceLimit { .. } => DocumentParseError::ExtractFailed {
      detail: RefusalDetail::LimitExceeded,
    },
    anydoc::ConvertError::Unsupported(_) => DocumentParseError::UnsupportedType,
    // NeedsOcr is PDF-only in anydoc and PDF is not supported here; any
    // other variant (Malformed/MissingPart/Io/future) is a malformed refusal.
    _ => DocumentParseError::malformed(),
  }
}

impl DocumentParser for AnydocParser {
  fn parser_id(&self) -> &'static str {
    "anydoc"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    anydoc_format(format).is_some()
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    self.extract_with(bytes, format, limits, ExtractionWants::ALL)
  }

  fn extract_with(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
    wants: ExtractionWants,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    let fmt = anydoc_format(format).ok_or(DocumentParseError::UnsupportedType)?;

    let document = anydoc::to_document(bytes, fmt).map_err(map_error)?;
    // The Markdown render is a second full parse of the package. An
    // attachment-only ingest discards it, so the consumer's hint decides
    // whether it runs at all.
    let markdown = if wants.markdown {
      let markdown =
        sanitize_markdown_links(&anydoc::to_markdown_bytes(bytes, fmt).map_err(map_error)?);
      // Bun's detector succeeds on a container even when no text can be read;
      // its *converter* is what refuses empty Markdown
      // (document-to-markdown.ts:254). Keep the stages separate: an empty
      // extraction is a valid detection result (`markdown: None`) so an
      // attachment-only upload stores it, while every page/conversion consumer
      // refuses it with Bun's conversion message.
      if markdown.trim().is_empty() {
        None
      } else {
        Some(markdown)
      }
    } else {
      None
    };

    // Plain search text is always needed (the attachment stores it), but it
    // is flattened incrementally: the walk stops at the cap instead of
    // building the full text first.
    let mut text = SearchTextFlattener::new(limits.max_text_source_chars);
    let mut keep_going = plain_text_blocks(&document.blocks, &mut text);
    for note in &document.notes {
      if !keep_going {
        break;
      }
      keep_going = plain_text_blocks(&note.blocks, &mut text);
    }
    let (text, truncated) = text.finish();

    let mut images: Vec<ExtractedImage> = Vec::new();
    let mut warnings = Vec::new();
    if wants.images {
      let mut facts = WalkFacts {
        alt_by_asset: HashMap::new(),
        unavailable_images: 0,
      };
      collect_block_facts(&document.blocks, &mut facts);
      for note in &document.notes {
        collect_block_facts(&note.blocks, &mut facts);
      }

      let mut skipped = 0usize;
      for asset in &document.assets {
        if !ACCEPTED_IMAGE_MIMES.contains(&asset.media_type.as_str()) {
          // Non-image assets (embedded objects) are not pictures to store;
          // Bun likewise only returns image attachments. Counted as skipped
          // only when the document actually referenced images we could not
          // bring across — handled below via unavailable facts.
          continue;
        }
        if asset.bytes.is_empty() {
          skipped += 1;
          continue;
        }
        let name = asset
          .origin_part
          .rsplit('/')
          .next()
          .unwrap_or("image")
          .to_string();
        let alt_text = alt_text_for(&facts, asset.id.0);
        images.push(ExtractedImage {
          name,
          mime_type: asset.media_type.clone(),
          bytes: asset.bytes.clone(),
          alt_text,
        });
      }
      if skipped > 0 || facts.unavailable_images > 0 {
        warnings.push(ExtractionWarning::images_not_imported());
      }
    }

    Ok(ExtractedDocument {
      format,
      text,
      markdown,
      metadata: DocumentMetadata::default(),
      images,
      warnings,
      truncated,
    })
  }
}
