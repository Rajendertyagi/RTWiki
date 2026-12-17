//! Small policy helpers (routing.ts / shared import policy).

use crate::features::attachments::models::ACCEPTED_DOCUMENT_FORMATS;
use crate::features::import::models::{ImportIntent, IngestWarning, UploadKind, UploadShape};
use crate::features::pages::models::PageType;

/// Lower-cased extension of a file name, without the leading dot
/// (`extensionOf`, `routing.ts:114-118`).
pub fn extension_of(file_name: &str) -> Option<String> {
    let dot = file_name.rfind('.')?;
    if dot == file_name.len() - 1 {
        return None;
    }
    Some(file_name[dot + 1..].to_lowercase())
}

/// Extensions that map onto an existing allowlist entry
/// (`EXTENSION_ALIASES`, `shared/import/policy.ts:58-61`).
fn extension_alias(ext: &str) -> &str {
    match ext {
        "markdown" => "md",
        "htm" => "html",
        other => other,
    }
}

/// Resolves an extension to an allowlist format
/// (`acceptedFormatForExtension`, `policy.ts:94-98`).
pub fn accepted_format_for_extension(extension: &str) -> Option<crate::features::attachments::models::AcceptedDocumentFormat> {
    let bare = extension.trim_start_matches('.').to_lowercase();
    let resolved = extension_alias(&bare);
    ACCEPTED_DOCUMENT_FORMATS
        .iter()
        .copied()
        .find(|format| format.ext == resolved)
}

/// Source-code extensions that become an inert Code Note
/// (`SOURCE_CODE_LANGUAGES`, `routing.ts:76-111`).
const SOURCE_CODE_LANGUAGES: &[(&str, &str)] = &[
    ("js", "javascript"),
    ("jsx", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("py", "python"),
    ("rb", "ruby"),
    ("go", "go"),
    ("rs", "rust"),
    ("java", "java"),
    ("c", "c"),
    ("cpp", "cpp"),
    ("h", "c"),
    ("hpp", "cpp"),
    ("cs", "csharp"),
    ("php", "php"),
    ("swift", "swift"),
    ("kt", "kotlin"),
    ("scala", "scala"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("sql", "sql"),
    ("json", "json"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("toml", "toml"),
    ("xml", "xml"),
    ("css", "css"),
    ("scss", "scss"),
    ("less", "less"),
    ("vue", "vue"),
    ("svelte", "svelte"),
];

/// The Code Note language for a source-code file name, or `None`
/// (`sourceCodeLanguageFor`).
pub fn source_code_language_for(file_name: &str) -> Option<String> {
    let ext = extension_of(file_name)?;
    SOURCE_CODE_LANGUAGES
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, language)| (*language).to_string())
}

/// Extensions hinted as `text/plain` when a multipart parser drops the part's
/// Content-Type (`TEXT_HINT_EXTENSIONS`, `routing.ts:138-149`).
const TEXT_HINT_EXTENSIONS: &[&str] = &[
    "mmd", "mermaid", "puml", "plantuml", "pu", "wsd", "iuml", "dot", "gv", "tsv",
];

/// A signature-less media-type hint derived from the filename
/// (`hintedTextTypeFor`, `routing.ts:151-158`).
pub fn hinted_text_type_for(file_name: &str) -> Option<String> {
    let ext = extension_of(file_name)?;
    if TEXT_HINT_EXTENSIONS.contains(&ext.as_str()) {
        return Some("text/plain".to_string());
    }
    if SOURCE_CODE_LANGUAGES.iter().any(|(candidate, _)| *candidate == ext) {
        return Some("text/plain".to_string());
    }
    let format = accepted_format_for_extension(&ext)?;
    if format.signatureless {
        Some(format.mime.to_string())
    } else {
        None
    }
}

/// True when the filename's extension disagrees with the detected bytes
/// (`hasExtensionMismatch`, `routing.ts:160-167`).
fn has_extension_mismatch(detected: &(impl UploadShape + ?Sized), original_name: &str) -> bool {
    let Some(ext) = extension_of(original_name) else {
        return false;
    };
    let Some(hinted) = accepted_format_for_extension(&ext) else {
        return false;
    };
    hinted.mime != detected.mime()
}

/// The routing decision for one detected upload (`ImportRoute`).
#[derive(Debug, Clone)]
pub struct ImportRoute {
    pub intent: ImportIntent,
    pub target_type: Option<PageType>,
    pub warnings: Vec<IngestWarning>,
    pub detected_format: String,
}

/// Computes the routing decision for a detected upload (`routeImport`,
/// `routing.ts:203-275`). Explicit intent/target always win.
pub fn route_import(
    detected: &(impl UploadShape + ?Sized),
    original_name: &str,
    requested_intent: Option<ImportIntent>,
    requested_target: Option<PageType>,
) -> ImportRoute {
    let mut warnings = Vec::new();
    if has_extension_mismatch(detected, original_name) {
        warnings.push(IngestWarning::extension_mismatch(detected.mime()));
    }

    let ext = detected.ext();
    let (default_intent, default_target): (ImportIntent, Option<PageType>) = match detected.kind()
    {
        UploadKind::Image | UploadKind::Media => (ImportIntent::Attach, None),
        UploadKind::LegacyDocument => (ImportIntent::Attach, None),
        UploadKind::Text => {
            if ext == "html" {
                warnings.push(IngestWarning::html_scripts_disabled());
                (ImportIntent::Convert, Some(PageType::Html))
            } else if ext == "csv" {
                (ImportIntent::Convert, Some(PageType::Markdown))
            } else if source_code_language_for(original_name).is_some() {
                (ImportIntent::Convert, Some(PageType::Code))
            } else {
                (ImportIntent::Convert, Some(PageType::Markdown))
            }
        }
        UploadKind::Document => {
            // Every recognised container is stored as an attachment by
            // default (the explicit list in Bun's matrix documents the
            // common ones; the fallback is the same).
            (ImportIntent::Attach, None)
        }
    };

    let intent = requested_intent.unwrap_or(default_intent);
    let target_type = match intent {
        ImportIntent::Attach => None,
        ImportIntent::FileNote => Some(PageType::File),
        ImportIntent::Convert => Some(requested_target.or(default_target).unwrap_or(PageType::Markdown)),
    };

    // A lossy conversion warning applies only when a container is actually
    // being converted into a note (`routing.ts:268-272`).
    if intent == ImportIntent::Convert && detected.kind() == UploadKind::Document {
        warnings.push(IngestWarning::lossy_conversion());
    }

    ImportRoute {
        intent,
        target_type,
        warnings,
        detected_format: detected.mime().to_string(),
    }
}
