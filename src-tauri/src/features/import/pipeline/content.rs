//! Converting a detected upload to Markdown (document-to-markdown.ts) and
//! the content serialisers.

use crate::documents::trait_api::DocumentFormat;
use crate::features::attachments::models::normalise_mime_type;
use crate::features::import::models::{
    DetectedUpload, IngestFailure, IngestRejectionReason, IngestWarning,
};
use crate::features::pages::models::{js_trim, MAX_PAGE_TITLE_LENGTH};

use super::formats::hinted_text_type_for;

pub(super) const CONVERSION_FAILED_MESSAGE: &str =
    "This document could not be converted into editable content.";

pub(super) fn conversion_failed() -> IngestFailure {
    IngestFailure::reject(
        IngestRejectionReason::ConversionFailed,
        422,
        CONVERSION_FAILED_MESSAGE,
    )
}

/// Converts a detected upload to Markdown (`documentToMarkdown`).
///
/// Embedded images are returned by the parser with their bytes; the Markdown
/// renderer behind the Phase 6 boundary emits them as alt text (a recorded,
/// owner-accepted parser difference), so no URL rewrite is possible here.
/// The images are still stored by the commit stage under allocated ids, so
/// nothing is silently dropped.
pub fn document_to_markdown(detected: &DetectedUpload) -> Result<(String, Vec<IngestWarning>), IngestFailure> {
    match detected {
        DetectedUpload::Text { raw_text, .. } => {
            if raw_text.trim().is_empty() {
                return Err(conversion_failed());
            }
            Ok((raw_text.clone(), Vec::new()))
        }
        DetectedUpload::Image { .. } | DetectedUpload::Media { .. } => Err(conversion_failed()),
        DetectedUpload::LegacyDocument { .. } => Err(conversion_failed()),
        DetectedUpload::Document { extracted, .. } => {
            let markdown = extracted
                .markdown
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(conversion_failed)?;
            Ok((
                markdown.to_string(),
                extracted
                    .warnings
                    .iter()
                    .map(|warning| IngestWarning::new(&warning.code, &warning.message))
                    .collect(),
            ))
        }
    }
}

/// Normalises a reported type exactly as `prepareImport` does
/// (`ingest-file.ts:206-222`).
pub(super) fn effective_reported_type(original_name: &str, reported: Option<&str>) -> Option<String> {
    let hinted = hinted_text_type_for(original_name);
    match reported {
        None => None,
        Some("") => hinted,
        Some(raw) => match normalise_mime_type(Some(raw)) {
            None => Some(raw.to_string()),
            Some(normalised) => {
                if DocumentFormat::signatureless_for_mime(&normalised).is_some()
                    || normalised.starts_with("image/")
                    || normalised.starts_with("audio/")
                    || normalised.starts_with("video/")
                {
                    Some(raw.to_string())
                } else {
                    hinted.or(Some(raw.to_string()))
                }
            }
        },
    }
}

/// Title derived from a file name (`importedNoteTitle`,
/// `shared/import/policy.ts:160-169`): strip the final extension, then clamp
/// to the page-title ceiling by UTF-16 units as JS `slice` does.
pub fn imported_note_title(file_name: &str) -> String {
    let trimmed = js_trim(file_name);
    // JS `/\.[^.]+$/`: the dot must have at least one non-dot character after it.
    let without_ext = match trimmed.rfind('.') {
        Some(dot) if dot > 0 && dot < trimmed.len() - 1 => js_trim(&trimmed[..dot]),
        _ => trimmed,
    };
    let title = if without_ext.is_empty() { trimmed } else { without_ext };
    let units: Vec<u16> = title.encode_utf16().take(MAX_PAGE_TITLE_LENGTH).collect();
    String::from_utf16_lossy(&units)
}

/// Serialises one page-content struct directly into its stored JSON string.
/// The structs below declare their fields in the exact key order the previous
/// `serde_json::Map` + `json!` construction produced (declaration order is
/// preserved by serde regardless of the `preserve_order` map setting), and
/// serialising once removes the intermediate `Value` and its cloned payloads.
fn to_content_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Markdown note content (`serializeMarkdownContent`).
#[derive(serde::Serialize)]
struct MarkdownContent<'a> {
    version: u32,
    markdown: &'a str,
}

/// File Note content (`serializeFileContent`).
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FileContent<'a> {
    version: u32,
    attachment_url: &'a str,
    display_name: &'a str,
    detected_format: &'a str,
}

/// Code note content (`serializeCodeContent`).
#[derive(serde::Serialize)]
struct CodeContent<'a> {
    version: u32,
    language: &'a str,
    source: &'a str,
}

/// HTML page content for an imported file (`serializeHtmlContentImport`):
/// scripts are disabled by default.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct HtmlContentImport<'a> {
    version: u32,
    html: &'a str,
    js_enabled: bool,
}

pub(super) fn serialize_markdown_content(markdown: &str) -> String {
    to_content_json(&MarkdownContent {
        version: 1,
        markdown,
    })
}

pub(super) fn serialize_file_content(attachment_url: &str, display_name: &str, detected_format: &str) -> String {
    to_content_json(&FileContent {
        version: 1,
        attachment_url,
        display_name,
        detected_format,
    })
}

pub(super) fn serialize_code_content(language: &str, source: &str) -> String {
    to_content_json(&CodeContent {
        version: 1,
        language,
        source,
    })
}

pub(super) fn serialize_html_content_import(html: &str) -> String {
    to_content_json(&HtmlContentImport {
        version: 3,
        html,
        js_enabled: false,
    })
}
