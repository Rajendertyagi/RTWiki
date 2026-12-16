//! The one shared ingestion pipeline (plan Phase 7; port of
//! `src/server/ingest/ingest-file.ts`, `detect-upload.ts`, `routing.ts` and
//! `csv-to-markdown.ts`).
//!
//! Both HTTP consumers use this module: the attachment upload route
//! (`POST /api/attachments`), and the import route family
//! (`/api/import`, `/preview`, `/confirm`, `/file-note-revision`), plus the
//! attachment Markdown route. No route owns detection, storage or
//! conversion logic.
//!
//! Stages, exactly as Bun's `prepareImport` / `commit*` split:
//!
//! ```text
//! source validation -> name validation -> reported-type hints
//!   -> detect (documents::detect + image/media structure)
//!   -> route (intent / target / warnings)
//!   -> convert (Markdown + warnings, images get ids)
//!   -> build descriptor (attachment, page, provenance, images)
//!   -> commit (ONE transaction: attachment, images, page, provenance,
//!              or attach-to-page revision + CAS update + operation)
//! ```
//!
//! Detection and conversion run before any write lock is taken, which is
//! what makes preview possible: `prepare_import` touches no database. The
//! commit wrappers replay the descriptor inside `BEGIN IMMEDIATE`, so a
//! failure in any item of a multi-file confirm rolls the whole set back.

use super::models::{
    accepted_image_format_for, accepted_media_format_for, CommittedImport, DetectedUpload,
    IngestDependencies, IngestFailure, IngestFileInput, IngestRejectionReason, IngestWarning,
    PreparedAttachment, PreparedImage, PreparedImport, PreparedPage, PreparedProvenance,
    PrepareResult, UploadKind, DEFAULT_IMPORTED_PAGE_TITLE,
};
use crate::core::config;
use crate::documents::trait_api::{
    flatten_search_text, DocumentFormat, DocumentParseError, ExtractedDocument,
};
use crate::features::attachments::models::{
    normalise_mime_type, ACCEPTED_DOCUMENT_FORMATS, MAX_STORED_NAME_CHARS,
};
use crate::features::attachments::repo as attachments_repo;
use crate::features::pages::models::{
    js_trim, CreatePageInput, PageError, PageType, RecoveryActor, RevisionCaptureKind,
    MAX_PAGE_TITLE_LENGTH,
};
use crate::features::pages::repo::{get_page_core, update_page_core, UpdatePageCoreFields};
use crate::features::pages::service::{
    capture_revision_core, create_page_core, log_operation_core, search_content_for_page_core,
};
use crate::features::pages::diagrams::parse_rich_content;
use crate::features::pages::models::OperationKind;
use crate::core::db::DbWorker;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Small policy helpers (routing.ts / shared import policy)
// ---------------------------------------------------------------------------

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
fn has_extension_mismatch(detected: &DetectedUpload, original_name: &str) -> bool {
    let Some(ext) = extension_of(original_name) else {
        return false;
    };
    let Some(hinted) = accepted_format_for_extension(&ext) else {
        return false;
    };
    hinted.mime != detected.mime()
}

// ---------------------------------------------------------------------------
// Routing (routing.ts)
// ---------------------------------------------------------------------------

/// The routing decision for one detected upload (`ImportRoute`).
#[derive(Debug, Clone)]
pub struct ImportRoute {
    pub intent: super::models::ImportIntent,
    pub target_type: Option<PageType>,
    pub warnings: Vec<IngestWarning>,
    pub detected_format: String,
}

/// Computes the routing decision for a detected upload (`routeImport`,
/// `routing.ts:203-275`). Explicit intent/target always win.
pub fn route_import(
    detected: &DetectedUpload,
    original_name: &str,
    requested_intent: Option<super::models::ImportIntent>,
    requested_target: Option<PageType>,
) -> ImportRoute {
    use super::models::ImportIntent;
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

// ---------------------------------------------------------------------------
// CSV -> Markdown (csv-to-markdown.ts)
// ---------------------------------------------------------------------------

/// Parses RFC-4180-style CSV; `None` means malformed.
fn parse_csv(text: &str) -> Option<Vec<Vec<String>>> {
    let chars: Vec<char> = text.chars().collect();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if in_quotes {
            if ch == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    field.push('"');
                    index += 2;
                    continue;
                }
                in_quotes = false;
                index += 1;
                continue;
            }
            field.push(ch);
            index += 1;
            continue;
        }
        if ch == '"' {
            if !field.is_empty() {
                return None;
            }
            in_quotes = true;
            index += 1;
            continue;
        }
        if ch == ',' {
            row.push(std::mem::take(&mut field));
            index += 1;
            continue;
        }
        if ch == '\n' || ch == '\r' {
            let mut step = 1;
            if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
                step = 2;
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
            index += step;
            continue;
        }
        field.push(ch);
        index += 1;
    }
    if in_quotes {
        return None;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    // One trailing empty row is a terminator, not content.
    if let Some(last) = rows.last() {
        if last.len() == 1 && last[0].is_empty() {
            rows.pop();
        }
    }
    Some(rows)
}

fn escape_cell(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last_was_newline = false;
    for ch in value.chars() {
        match ch {
            '|' => out.push_str("\\|"),
            '\r' | '\n' => {
                if !last_was_newline {
                    out.push(' ');
                }
                last_was_newline = true;
            }
            other => {
                last_was_newline = false;
                out.push(other);
            }
        }
    }
    out
}

/// Bounded CSV → Markdown table conversion (`csvToMarkdown`,
/// `csv-to-markdown.ts:89-109`): a malformed file falls back to its text with
/// a warning, and a file past the row cap is bounded with a warning.
pub fn csv_to_markdown(raw_text: &str) -> (String, Vec<IngestWarning>) {
    let Some(rows) = parse_csv(raw_text) else {
        return (
            raw_text.to_string(),
            vec![IngestWarning::new(
                "csv/parse_fallback",
                "This CSV could not be parsed as a table, so its text was imported unchanged. The original file is kept as an attachment.",
            )],
        );
    };
    let Some(header) = rows.first() else {
        return (raw_text.to_string(), Vec::new());
    };
    let mut warnings = Vec::new();
    let bounded: Vec<&Vec<String>> = rows.iter().take(config::CSV_TABLE_MAX_ROWS + 1).collect();
    if rows.len() > bounded.len() {
        warnings.push(IngestWarning::new(
            "csv/truncated",
            "This spreadsheet has more rows than the table preview can show. The full file is kept as an attachment.",
        ));
    }
    let mut lines = Vec::with_capacity(bounded.len());
    lines.push(format!(
        "| {} |",
        header.iter().map(|cell| escape_cell(cell)).collect::<Vec<_>>().join(" | ")
    ));
    lines.push(format!(
        "| {} |",
        header.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
    ));
    for cells in bounded.iter().skip(1) {
        lines.push(format!(
            "| {} |",
            cells.iter().map(|cell| escape_cell(cell)).collect::<Vec<_>>().join(" | ")
        ));
    }
    (lines.join("\n"), warnings)
}

/// JS `String.prototype.slice(0, maxUnits)` over UTF-16 code units, never
/// splitting a surrogate pair. Returns the slice and whether anything was
/// dropped (`text.length > maxUnits`).
pub fn slice_utf16_units(text: &str, max_units: usize) -> (String, bool) {
    let truncated = crate::documents::trait_api::utf16_len(text) > max_units;
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if units + width > max_units {
            break;
        }
        out.push(ch);
        units += width;
    }
    (out, truncated)
}

// ---------------------------------------------------------------------------
// Checksums (attachment-repository.ts `checksumOf`)
// ---------------------------------------------------------------------------

/// SHA-256 of the bytes, hex, first 32 characters — exactly Bun's
/// `checksumOf` (`Bun.CryptoHasher('sha256').digest('hex').slice(0, 32)`).
pub fn checksum_of(bytes: &[u8]) -> String {
    let digest = sha256(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex.truncate(32);
    hex
}

/// A dependency-free SHA-256 (FIPS 180-4). The crate tree has no hash
/// package and the plan forbids adding infrastructure for one checksum.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut padded = bytes.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Image detection (port of attachments/image-detect.ts + shared allowlist)
// ---------------------------------------------------------------------------

const SVG_SNIFF_BYTES: usize = 1024;

/// Whether the leading bytes are an SVG document (`looksLikeSvg`).
pub fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(SVG_SNIFF_BYTES)];
    if head.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    let rest = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let lower = rest.to_lowercase();
    let Some(index) = lower.find("<svg") else {
        return false;
    };
    let after = lower[index + 4..].chars().next();
    matches!(after, Some(c) if c.is_whitespace() || c == '/' || c == '>')
}

fn u16be(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn u16le(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32be(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn u32le(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// A PNG is accepted only when the signature is followed by a well-formed
/// chunk sequence: a 13-byte `IHDR` first and an `IEND` terminator, with every
/// chunk length inside the buffer and a bounded chunk count. This is the
/// structural check `file-type` performs; a bare signature is not enough.
fn png_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 8 + 12 + 13 + 12 || bytes[..8] != PNG_SIGNATURE {
        return false;
    }
    let mut at = 8usize;
    let mut chunks = 0usize;
    let mut first = true;
    while chunks < 10_000 {
        let Some(length) = u32be(bytes, at).map(|v| v as usize) else {
            return false;
        };
        let Some(kind) = bytes.get(at + 4..at + 8) else {
            return false;
        };
        let end = match at.checked_add(12).and_then(|v| v.checked_add(length)) {
            Some(end) if end <= bytes.len() => end,
            _ => return false,
        };
        if first {
            if kind != b"IHDR" || length != 13 {
                return false;
            }
            first = false;
        }
        if kind == b"IEND" {
            return length == 0;
        }
        at = end;
        chunks += 1;
    }
    false
}

fn png_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    if bytes.len() < 8 + 8 + 8 {
        return (None, None);
    }
    let width = u32be(bytes, 16).map(u64::from);
    let height = u32be(bytes, 20).map(u64::from);
    (width, height)
}

fn gif_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 13 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
}

fn gif_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    (
        u16le(bytes, 6).map(u64::from),
        u16le(bytes, 8).map(u64::from),
    )
}

fn jpeg_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
}

fn jpeg_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let mut at = 2usize;
    while at + 4 <= bytes.len() {
        if bytes[at] != 0xFF {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        // Standalone markers carry no length.
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            at += 2;
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let Some(length) = u16be(bytes, at + 2).map(usize::from) else {
            break;
        };
        let is_sof = matches!(marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof {
            let height = u16be(bytes, at + 5).map(u64::from);
            let width = u16be(bytes, at + 7).map(u64::from);
            return (width, height);
        }
        at = at.saturating_add(2 + length);
    }
    (None, None)
}

fn webp_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 16 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn webp_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let Some(kind) = bytes.get(at..at + 4) else {
            break;
        };
        let Some(size) = u32le(bytes, at + 4).map(|v| v as usize) else {
            break;
        };
        let data = at + 8;
        match kind {
            b"VP8X" => {
                let width = bytes.get(data + 4..data + 7).map(|s| {
                    u64::from(s[0]) | (u64::from(s[1]) << 8) | (u64::from(s[2]) << 16)
                });
                let height = bytes.get(data + 7..data + 10).map(|s| {
                    u64::from(s[0]) | (u64::from(s[1]) << 8) | (u64::from(s[2]) << 16)
                });
                return (
                    width.map(|w| w + 1),
                    height.map(|h| h + 1),
                );
            }
            b"VP8 " => {
                if bytes.get(data + 3..data + 6) == Some(&[0x9d, 0x01, 0x2a]) {
                    let width = u16le(bytes, data + 6).map(|v| u64::from(v & 0x3fff));
                    let height = u16le(bytes, data + 8).map(|v| u64::from(v & 0x3fff));
                    return (width, height);
                }
            }
            b"VP8L" => {
                if bytes.get(data) == Some(&0x2f) {
                    let bits = u32le(bytes, data + 1).unwrap_or(0);
                    let width = u64::from(bits & 0x3fff) + 1;
                    let height = u64::from((bits >> 14) & 0x3fff) + 1;
                    return (Some(width), Some(height));
                }
            }
            _ => {}
        }
        at = match at.checked_add(8 + size + (size & 1)) {
            Some(next) if next > at => next,
            _ => break,
        };
    }
    (None, None)
}

fn avif_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let major = &bytes[8..12];
    if major == b"avif" || major == b"avis" {
        return true;
    }
    let Some(size) = u32be(bytes, 0).map(|v| v as usize) else {
        return false;
    };
    let end = size.min(bytes.len());
    let mut at = 16usize;
    while at + 4 <= end {
        let Some(brand) = bytes.get(at..at + 4) else {
            break;
        };
        if brand == b"avif" || brand == b"avis" {
            return true;
        }
        at += 4;
    }
    false
}

fn iso_bmff_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    // ispe box: size(4) type(4) version/flags(4) width(4) height(4).
    let limit = bytes.len().min(8 * 1024 * 1024);
    let mut at = 0usize;
    while at + 12 <= limit {
        if &bytes[at..at + 4] == b"ispe" {
            let width = u32be(bytes, at + 8).map(u64::from);
            let height = u32be(bytes, at + 12).map(u64::from);
            return (width, height);
        }
        at += 1;
    }
    (None, None)
}

fn bmp_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return false;
    }
    let dib = u32le(bytes, 14).unwrap_or(0);
    matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

fn bmp_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let width = bytes
        .get(18..22)
        .map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]).unsigned_abs() as u64);
    let height = bytes
        .get(22..26)
        .map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]).unsigned_abs() as u64);
    (width, height)
}

/// Structural image detection: the allowlist decides the recorded type, the
/// bytes provide the evidence. `None` means "not an accepted image".
pub fn detect_image_format(bytes: &[u8]) -> Option<super::models::AcceptedImageFormat> {
    if png_valid(bytes) {
        return accepted_image_format_for("image/png");
    }
    if jpeg_valid(bytes) {
        return accepted_image_format_for("image/jpeg");
    }
    if gif_valid(bytes) {
        return accepted_image_format_for("image/gif");
    }
    if webp_valid(bytes) {
        return accepted_image_format_for("image/webp");
    }
    if avif_valid(bytes) {
        return accepted_image_format_for("image/avif");
    }
    if bmp_valid(bytes) {
        return accepted_image_format_for("image/bmp");
    }
    None
}

/// Reads dimensions from headers only (`readDimensions`): an unreadable
/// header is not a rejection on its own.
pub fn read_dimensions(
    bytes: &[u8],
    format: super::models::AcceptedImageFormat,
) -> (Option<u64>, Option<u64>) {
    match format.mime {
        "image/png" => png_dimensions(bytes),
        "image/gif" => gif_dimensions(bytes),
        "image/jpeg" => jpeg_dimensions(bytes),
        "image/webp" => webp_dimensions(bytes),
        "image/avif" => iso_bmff_dimensions(bytes),
        "image/bmp" => bmp_dimensions(bytes),
        _ => (None, None),
    }
}

/// Pixel count, or `None` when either dimension is unknown
/// (`pixelCount`). Computed exactly (u128) so no declared dimension can
/// overflow into a small number.
pub fn pixel_count(width: Option<u64>, height: Option<u64>) -> Option<u128> {
    let width = width? as u128;
    let height = height? as u128;
    Some(width * height)
}

// ---------------------------------------------------------------------------
// Media detection (magic bytes -> shared media allowlist)
// ---------------------------------------------------------------------------

fn iso_ftyp_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let major = &bytes[8..12];
    match major {
        b"M4A " | b"M4B " | b"M4P " => Some("audio/mp4"),
        b"qt  " => Some("video/quicktime"),
        _ => Some("video/mp4"),
    }
}

/// Structural media detection: maps the bytes to one accepted media MIME.
pub fn detect_media_format(bytes: &[u8]) -> Option<super::models::AcceptedMediaFormat> {
    if bytes.len() < 4 {
        return None;
    }
    let mime: &'static str = if &bytes[0..3] == b"ID3" {
        "audio/mpeg"
    } else if bytes[0] == 0xFF && (bytes[1] & 0xF6) == 0xF0 {
        // ADTS AAC sync (0xFFF with layer bits 00).
        "audio/aac"
    } else if bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        "audio/mpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        "audio/wav"
    } else if bytes.starts_with(b"fLaC") {
        "audio/flac"
    } else if bytes.starts_with(b"OggS") {
        let window = &bytes[..bytes.len().min(64 * 1024)];
        if window.windows(6).any(|w| w == b"theora") {
            "video/ogg"
        } else {
            "audio/ogg"
        }
    } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let window = &bytes[..bytes.len().min(64)];
        if window.windows(4).any(|w| w == b"webm") {
            "video/webm"
        } else {
            return None;
        }
    } else if let Some(ftyp_mime) = iso_ftyp_mime(bytes) {
        ftyp_mime
    } else {
        return None;
    };
    accepted_media_format_for(mime)
}

// ---------------------------------------------------------------------------
// Upload detection (detect-upload.ts `detectUpload`)
// ---------------------------------------------------------------------------

/// Picks the production parser that supports `format`, in dispatch order.
fn parser_id_for(format: DocumentFormat) -> Option<&'static str> {
    crate::documents::all_parsers()
        .into_iter()
        .find(|parser| parser.supports(format))
        .map(|parser| parser.parser_id())
}

/// Runs one parse through the Phase 6 worker pool (hard deadline, bounded
/// concurrency). The blocking worker call runs on Tokio's blocking pool, never
/// on a request thread or the DB thread.
pub async fn extract_through_worker(
    format: DocumentFormat,
    bytes: &[u8],
    deps: &IngestDependencies,
) -> Result<ExtractedDocument, DocumentParseError> {
    let parser_id = parser_id_for(format).ok_or_else(|| DocumentParseError::UnsupportedParser {
        parser_id: format.ext().to_string(),
    })?;
    let pool = deps.parser_pool.clone();
    let limits = deps.limits.clone();
    let bytes = bytes.to_vec();
    let report = tokio::task::spawn_blocking(move || pool.parse_report(parser_id, format, &bytes, &limits))
        .await
        .map_err(|_| DocumentParseError::WorkerFailed("parser task failed".to_string()))?;
    report.result
}

/// Maps a document-detection refusal to Bun's `IngestFailure`
/// (`fromDetectFailure`, `ingest-file.ts:112-129`).
fn from_detect_failure(err: DocumentParseError) -> IngestFailure {
    match err {
        DocumentParseError::Empty => IngestFailure::reject(
            IngestRejectionReason::Empty,
            400,
            "That file is empty.",
        ),
        DocumentParseError::UnsupportedType => IngestFailure::reject(
            IngestRejectionReason::UnsupportedType,
            415,
            "That file type is not supported.",
        ),
        DocumentParseError::LegacyOffice => IngestFailure::reject(
            IngestRejectionReason::LegacyOffice,
            422,
            "Save as .docx, .xlsx or .pptx and try again.",
        ),
        DocumentParseError::PasswordProtected => IngestFailure::reject(
            IngestRejectionReason::PasswordProtected,
            422,
            "Remove the password and try again.",
        ),
        DocumentParseError::ExtractFailed { .. }
        | DocumentParseError::ConversionFailed
        | DocumentParseError::WorkerTimeout
        | DocumentParseError::WorkerFailed(_)
        | DocumentParseError::UnsupportedParser { .. } => IngestFailure::reject(
            IngestRejectionReason::ExtractFailed,
            422,
            "That document could not be opened.",
        ),
    }
}

/// A document container that was identified but could not be read: same
/// final answer as Bun's recognised-then-refused path.
fn extract_failure(err: DocumentParseError) -> IngestFailure {
    match err {
        DocumentParseError::WorkerTimeout => IngestFailure::reject(
            IngestRejectionReason::ExtractFailed,
            422,
            "That document could not be opened.",
        ),
        DocumentParseError::PasswordProtected => IngestFailure::reject(
            IngestRejectionReason::PasswordProtected,
            422,
            "Remove the password and try again.",
        ),
        other => from_detect_failure(other),
    }
}

/// The full detection pipeline used by the ingest core (`detectUpload`):
/// document detection first so bytes outrank the reported type, then the
/// image and media allowlists.
pub async fn detect_upload(
    bytes: &[u8],
    reported_type: Option<&str>,
    deps: &IngestDependencies,
) -> Result<DetectedUpload, IngestFailure> {
    let document = crate::documents::detect::detect_document(bytes, reported_type, &deps.limits);
    match document {
        Ok(crate::documents::detect::DetectedDocument::SignaturelessText {
            format,
            raw_text,
            truncated,
        }) => {
            return Ok(DetectedUpload::Text {
                format,
                raw_text,
                truncated,
            })
        }
        Ok(crate::documents::detect::DetectedDocument::LegacyDocument { format }) => {
            return Ok(DetectedUpload::LegacyDocument { format })
        }
        Ok(crate::documents::detect::DetectedDocument::Container { format }) => {
            let extracted = extract_through_worker(format, bytes, deps)
                .await
                .map_err(extract_failure)?;
            return Ok(DetectedUpload::Document {
                format,
                extracted: Box::new(extracted),
            });
        }
        Err(err)
            if matches!(
                err,
                DocumentParseError::Empty
                    | DocumentParseError::ExtractFailed { .. }
                    | DocumentParseError::LegacyOffice
                    | DocumentParseError::PasswordProtected
            ) =>
        {
            // Final answers: reading these as an image would replace the
            // real diagnosis with "unsupported".
            return Err(from_detect_failure(err));
        }
        Err(_) => {}
    }

    // Image next (SVG is its own refusal).
    if looks_like_svg(bytes) {
        return Err(IngestFailure::reject(
            IngestRejectionReason::SvgNotSupported,
            415,
            "SVG files are not supported.",
        ));
    }
    if let Some(format) = detect_image_format(bytes) {
        let (width, height) = read_dimensions(bytes, format);
        if let Some(pixels) = pixel_count(width, height) {
            if pixels > deps.max_image_pixels as u128 {
                return Err(IngestFailure::reject(
                    IngestRejectionReason::TooManyPixels,
                    413,
                    "That image has too many pixels.",
                ));
            }
        }
        return Ok(DetectedUpload::Image {
            format,
            width,
            height,
        });
    }

    if let Some(format) = detect_media_format(bytes) {
        return Ok(DetectedUpload::Media { format });
    }

    Err(IngestFailure::reject(
        IngestRejectionReason::UnsupportedType,
        415,
        "That file type is not supported.",
    ))
}

// ---------------------------------------------------------------------------
// Converting a detected upload to Markdown (document-to-markdown.ts)
// ---------------------------------------------------------------------------

const CONVERSION_FAILED_MESSAGE: &str = "This document could not be converted into editable content.";

fn conversion_failed() -> IngestFailure {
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

// ---------------------------------------------------------------------------
// Preparing one import (prepareImport)
// ---------------------------------------------------------------------------

/// Normalises a reported type exactly as `prepareImport` does
/// (`ingest-file.ts:206-222`).
fn effective_reported_type(original_name: &str, reported: Option<&str>) -> Option<String> {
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

fn json_object(entries: &[(&str, serde_json::Value)]) -> String {
    let mut map = serde_json::Map::new();
    for (key, value) in entries {
        map.insert((*key).to_string(), value.clone());
    }
    serde_json::to_string(&serde_json::Value::Object(map)).unwrap_or_default()
}

fn serialize_markdown_content(markdown: &str) -> String {
    json_object(&[
        ("version", serde_json::json!(1)),
        ("markdown", serde_json::json!(markdown)),
    ])
}

fn serialize_file_content(attachment_url: &str, display_name: &str, detected_format: &str) -> String {
    json_object(&[
        ("version", serde_json::json!(1)),
        ("attachmentUrl", serde_json::json!(attachment_url)),
        ("displayName", serde_json::json!(display_name)),
        ("detectedFormat", serde_json::json!(detected_format)),
    ])
}

fn serialize_code_content(language: &str, source: &str) -> String {
    json_object(&[
        ("version", serde_json::json!(1)),
        ("language", serde_json::json!(language)),
        ("source", serde_json::json!(source)),
    ])
}

fn serialize_html_content_import(html: &str) -> String {
    json_object(&[
        ("version", serde_json::json!(3)),
        ("html", serde_json::json!(html)),
        ("jsEnabled", serde_json::json!(false)),
    ])
}

/// Validates, detects and converts one file into a descriptor ready to
/// commit (`prepareImport`, `ingest-file.ts:174-512`). No database access.
pub async fn prepare_import(
    input: &IngestFileInput,
    deps: &IngestDependencies,
) -> PrepareResult {
    use super::models::ImportIntent;

    if input.source_kind != super::models::IMPORT_SOURCE_FILE {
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
    let detected = detect_upload(&input.bytes, reported_type.as_deref(), deps).await?;

    let explicit_intent = input.intent;
    let route = route_import(
        &detected,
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
                        format_thousands(config::MAX_TEXT_SOURCE_CHARS as u64)
                    ),
                ));
            }
        }
    }

    let needs_markdown = create_page
        && (target_type == Some(PageType::Markdown)
            || target_type == Some(PageType::Rich)
            || (matches!(target_type, Some(PageType::Html) | Some(PageType::Code))
                && kind != UploadKind::Text));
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
    let mut extracted_images: Vec<crate::documents::trait_api::ExtractedImage> = Vec::new();
    if let DetectedUpload::Document { extracted, .. } = &detected {
        if create_page {
            extracted_images = extracted.images.clone();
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
                let (converted, warnings) = csv_to_markdown(raw_text);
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
    if kind == UploadKind::Document && input.bytes.len() as u64 > deps.document_size_warning_bytes {
        warnings.push(IngestWarning::new(
            "document_size_warning",
            "This document is large. It was added, but it may be slow to open and search.",
        ));
    }

    let attachment_id = uuid::Uuid::new_v4().to_string();
    let page_id = if create_page {
        Some(uuid::Uuid::new_v4().to_string())
    } else {
        None
    };
    let original_name = normalise_original_name(&input.original_name).unwrap_or_else(|| "import".to_string());
    let checksum = checksum_of(&input.bytes);
    let extracted_text: Option<String> = match kind {
        UploadKind::Document => match &detected {
            DetectedUpload::Document { extracted, .. } => Some(extracted.text.clone()),
            _ => None,
        },
        UploadKind::Text => match &detected {
            DetectedUpload::Text { raw_text, .. } => {
                Some(flatten_search_text(raw_text, config::MAX_TEXT_SOURCE_CHARS).0)
            }
            _ => None,
        },
        // Stored view-only with no extracted text (Track A2).
        UploadKind::LegacyDocument => Some(String::new()),
        UploadKind::Image | UploadKind::Media => None,
    };

    let mut images: Vec<PreparedImage> = Vec::new();
    for (index, image) in extracted_images.iter().enumerate() {
        let id = image_ids
            .get(&index)
            .cloned()
            .ok_or_else(|| conversion_failed())?;
        images.push(PreparedImage {
            id,
            mime_type: image.mime_type.clone(),
            byte_size: image.bytes.len() as i64,
            original_name: image.name.clone(),
            checksum: checksum_of(&image.bytes),
            data: image.bytes.clone(),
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

/// `100000` -> `"100,000"` (JS `toLocaleString('en-US')` for integers).
fn format_thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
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

// ---------------------------------------------------------------------------
// Committing prepared imports
// ---------------------------------------------------------------------------

/// A commit failure the route must distinguish: a structured refusal, a
/// caller-validation answer (`invalid_field` 400), or an internal failure.
#[derive(Debug)]
pub enum CommitError {
    Refused(IngestFailure),
    Validation(String),
    Internal(PageError),
}

fn map_commit_page_error(err: PageError) -> CommitError {
    match err {
        PageError::Hierarchy { .. } => CommitError::Refused(IngestFailure::reject(
            IngestRejectionReason::ParentNotFound,
            404,
            "Parent page not found",
        )),
        PageError::VersionConflict { .. } => CommitError::Refused(IngestFailure::reject(
            IngestRejectionReason::VersionConflict,
            409,
            "That page changed since you opened it. Reload it and try again.",
        )),
        PageError::Validation(message) => CommitError::Validation(message),
        PageError::PageValidation(message) => CommitError::Refused(IngestFailure::reject(
            IngestRejectionReason::ConversionFailed,
            422,
            message,
        )),
        other => CommitError::Internal(other),
    }
}

fn append_attachment_reference(stored_content: &str, attachment_id: &str, display_name: &str) -> String {
    let url = format!("/api/attachments/{attachment_id}");
    let parsed: Option<serde_json::Value> = serde_json::from_str(stored_content).ok();
    if let Some(serde_json::Value::Array(mut blocks)) = parsed {
        blocks.push(serde_json::json!({
            "type": "paragraph",
            "content": [
                {
                    "type": "link",
                    "href": url,
                    "content": [{ "type": "text", "text": display_name, "styles": {} }]
                }
            ]
        }));
        return serde_json::Value::Array(blocks).to_string();
    }
    format!("{stored_content}\n\n[{display_name}]({url})\n")
}

/// Writes one prepared import inside the caller's transaction
/// (`commitPreparedImportCore`, `ingest-file.ts:519-632`). Throws on failure so
/// the caller rolls back; no `BEGIN` here.
pub fn commit_prepared_import_core(
    conn: &mut rusqlite::Connection,
    prepared: &PreparedImport,
) -> Result<CommittedImport, CommitError> {
    attachments_repo::insert_attachment_core(
        conn,
        &attachments_repo::NewAttachment {
            id: prepared.attachment.id.clone(),
            mime_type: prepared.attachment.mime_type.clone(),
            byte_size: prepared.attachment.byte_size,
            kind: prepared.attachment.kind.clone(),
            extracted_text: prepared.attachment.extracted_text.clone(),
            original_name: Some(prepared.attachment.original_name.clone()),
            checksum: Some(prepared.attachment.checksum.clone()),
            data: Some(prepared.attachment.data.clone()),
            deleted_at: None,
        },
    )
    .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;

    if let Some(page) = &prepared.page {
        let provenance = prepared.provenance.as_ref().ok_or_else(|| {
            CommitError::Internal(PageError::Validation(
                "Invariant: page requested without a provenance descriptor".to_string(),
            ))
        })?;
        for image in &prepared.images {
            attachments_repo::insert_attachment_core(
                conn,
                &attachments_repo::NewAttachment {
                    id: image.id.clone(),
                    mime_type: image.mime_type.clone(),
                    byte_size: image.byte_size,
                    kind: "image".to_string(),
                    extracted_text: None,
                    original_name: Some(image.original_name.clone()),
                    checksum: Some(image.checksum.clone()),
                    data: Some(image.data.clone()),
                    deleted_at: None,
                },
            )
            .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;
        }
        let created = create_page_core(
            conn,
            &page.id,
            &CreatePageInput {
                title: page.title.clone(),
                page_type: page.page_type,
                content: page.content.clone(),
                parent_id: page.parent_id.clone(),
                icon: page.icon,
                color: page.color,
                template_id: None,
                is_template: None,
                is_snippet: None,
            },
        )
        .map_err(map_commit_page_error)?;
        let _ = created;
        attachments_repo::insert_import_source_core(
            conn,
            &attachments_repo::NewImportSource {
                id: provenance.id.clone(),
                page_id: page.id.clone(),
                attachment_id: prepared.attachment.id.clone(),
                source_kind: provenance.source_kind.clone(),
                original_name: provenance.original_name.clone(),
                byte_size: provenance.byte_size,
                checksum: provenance.checksum.clone(),
                mime_type: provenance.mime_type.clone(),
            },
        )
        .map_err(|err| CommitError::Internal(page_error_from_attachment(err)))?;
    }

    if let Some(attach) = &prepared.attach_to_page {
        let target = get_page_core(conn, &attach.page_id)
            .map_err(map_commit_page_error)?
            .ok_or_else(|| {
                CommitError::Refused(IngestFailure::reject(
                    IngestRejectionReason::ParentNotFound,
                    404,
                    "Parent page not found",
                ))
            })?;
        if target.page_type != PageType::Rich && target.page_type != PageType::Markdown {
            return Err(CommitError::Validation(
                "Attachments can only be added to notes and Markdown pages.".to_string(),
            ));
        }
        let new_content = append_attachment_reference(
            &target.content,
            &prepared.attachment.id,
            &prepared.attachment.original_name,
        );
        // Keep the existing searchable text and add the new document's text.
        let before_search_content: String = conn
            .query_row(
                "SELECT content FROM search_index WHERE page_id = ?",
                rusqlite::params![target.id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let search_content = [before_search_content.as_str(), prepared.attachment.extracted_text.as_deref().unwrap_or("")]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        let before_revision_id = capture_revision_core(
            conn,
            &target,
            &before_search_content,
            RevisionCaptureKind::BeforeUpdate,
            RecoveryActor::LocalClient,
            None,
            None,
        )
        .map_err(map_commit_page_error)?;
        let updated = update_page_core(
            conn,
            &target.id,
            &UpdatePageCoreFields {
                content: Some(new_content),
                search_content: Some(search_content),
                version: attach.expected_version,
                ..Default::default()
            },
        )
        .map_err(map_commit_page_error)?;
        if updated.is_none() {
            return Err(CommitError::Refused(IngestFailure::reject(
                IngestRejectionReason::ParentNotFound,
                404,
                "Parent page not found",
            )));
        }
        log_operation_core(
            conn,
            OperationKind::PageUpdate,
            Some(&target.id),
            Some(&before_revision_id),
            RecoveryActor::LocalClient,
        )
        .map_err(map_commit_page_error)?;
    }

    Ok(CommittedImport {
        page_id: prepared.page.as_ref().map(|page| page.id.clone()),
        attachment_id: prepared.attachment.id.clone(),
        mime_type: prepared.mime_type.clone(),
        byte_size: prepared.byte_size,
        warnings: prepared.warnings.clone(),
    })
}

fn page_error_from_attachment(err: crate::features::attachments::models::AttachmentError) -> PageError {
    match err {
        crate::features::attachments::models::AttachmentError::Database(core) => {
            PageError::Database(core)
        }
    }
}

/// `BEGIN IMMEDIATE`, run `f`, `COMMIT` on success, `ROLLBACK` on any
/// failure. Mirrors the pages repository's helper but keeps the richer
/// [`CommitError`] (refusal / validation / internal) intact.
fn with_commit_tx<T>(
    conn: &mut rusqlite::Connection,
    f: impl FnOnce(&mut rusqlite::Connection) -> Result<T, CommitError>,
) -> Result<T, CommitError> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|err| CommitError::Internal(err.into()))?;
    match f(conn) {
        Ok(value) => match conn.execute_batch("COMMIT") {
            Ok(()) => Ok(value),
            Err(commit_err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(CommitError::Internal(commit_err.into()))
            }
        },
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

/// Commits one prepared import in a single transaction
/// (`commitPreparedImport`).
pub async fn commit_prepared_import(
    worker: &DbWorker,
    prepared: PreparedImport,
) -> Result<CommittedImport, CommitError> {
    worker
        .submit(move |conn| {
            Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
                commit_prepared_import_core(c, &prepared)
            }))
        })
        .await
        .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

/// Commits every prepared import in ONE transaction
/// (`commitPreparedImports`): the confirm path. Any failure rolls the whole
/// set back, so no partial import is ever observable.
pub async fn commit_prepared_imports(
    worker: &DbWorker,
    prepareds: Vec<PreparedImport>,
) -> Result<Vec<CommittedImport>, CommitError> {
    worker
        .submit(move |conn| {
            Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
                let mut committed = Vec::with_capacity(prepareds.len());
                for prepared in &prepareds {
                    committed.push(commit_prepared_import_core(c, prepared)?);
                }
                Ok(committed)
            }))
        })
        .await
        .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

// ---------------------------------------------------------------------------
// File Note revision replacement
// ---------------------------------------------------------------------------

/// Caller-supplied fields of a File Note revision.
#[derive(Debug, Clone)]
pub struct FileNoteRevisionInput {
    pub page_id: String,
    pub expected_version: i64,
    pub display_name: String,
    /// Advisory client hint; byte detection is authoritative.
    pub detected_format: String,
}

/// Commits one File Note revision in a single transaction
/// (`replaceFileNoteAttachment`). The attachment, the before_update
/// revision, the CAS page write and the operation row commit together.
pub async fn replace_file_note_attachment(
    worker: &DbWorker,
    prepared: PreparedImport,
    input: FileNoteRevisionInput,
) -> Result<(crate::features::pages::models::Page, String), CommitError> {
    fn revision_error(err: PageError) -> CommitError {
        match err {
            PageError::VersionConflict { .. } => CommitError::Refused(IngestFailure::reject(
                IngestRejectionReason::VersionConflict,
                409,
                "That page changed since you opened it. Reload it and try again.",
            )),
            PageError::NotFound(_) => CommitError::Refused(IngestFailure::reject(
                IngestRejectionReason::ParentNotFound,
                404,
                "Document not found",
            )),
            PageError::Validation(message) => CommitError::Validation(message),
            other => CommitError::Internal(other),
        }
    }

    worker
        .submit(move |conn| {
            Ok::<_, crate::core::error::CoreError>(with_commit_tx(conn, |c| {
                attachments_repo::insert_attachment_core(
                    c,
                    &attachments_repo::NewAttachment {
                        id: prepared.attachment.id.clone(),
                        mime_type: prepared.attachment.mime_type.clone(),
                        byte_size: prepared.attachment.byte_size,
                        kind: prepared.attachment.kind.clone(),
                        extracted_text: prepared.attachment.extracted_text.clone(),
                        original_name: Some(prepared.attachment.original_name.clone()),
                        checksum: Some(prepared.attachment.checksum.clone()),
                        data: Some(prepared.attachment.data.clone()),
                        deleted_at: None,
                    },
                )
                .map_err(page_error_from_attachment)
                .map_err(revision_error)?;

                let target = get_page_core(c, &input.page_id)
                    .map_err(revision_error)?
                    .ok_or_else(|| {
                        revision_error(PageError::NotFound(input.page_id.clone()))
                    })?;
                if target.page_type != PageType::File {
                    return Err(CommitError::Validation(
                        "A new revision can only be uploaded to a Document.".to_string(),
                    ));
                }
                let content = serialize_file_content(
                    &format!("/api/attachments/{}", prepared.attachment.id),
                    &input.display_name,
                    if prepared.attachment.mime_type.is_empty() {
                        &input.detected_format
                    } else {
                        &prepared.attachment.mime_type
                    },
                );
                let before_search_content =
                    search_content_for_page_core(c, &target.page_type, &target.content)
                        .map_err(revision_error)?;
                let search_content = search_content_for_page_core(c, &PageType::File, &content)
                    .map_err(revision_error)?;
                let before_revision_id = capture_revision_core(
                    c,
                    &target,
                    &before_search_content,
                    RevisionCaptureKind::BeforeUpdate,
                    RecoveryActor::LocalClient,
                    None,
                    None,
                )
                .map_err(revision_error)?;
                let updated = update_page_core(
                    c,
                    &target.id,
                    &UpdatePageCoreFields {
                        content: Some(content),
                        search_content: Some(search_content),
                        version: input.expected_version,
                        ..Default::default()
                    },
                )
                .map_err(revision_error)?
                .ok_or_else(|| revision_error(PageError::NotFound(target.id.clone())))?;
                log_operation_core(
                    c,
                    OperationKind::PageUpdate,
                    Some(&target.id),
                    Some(&before_revision_id),
                    RecoveryActor::LocalClient,
                )
                .map_err(revision_error)?;
                Ok((updated, prepared.attachment.id.clone()))
            }))
        })
        .await
        .map_err(|err| CommitError::Internal(PageError::Database(err)))?
}

// ---------------------------------------------------------------------------
// One-shot ingest
// ---------------------------------------------------------------------------

/// Prepare, then commit one file (`ingestFile`).
pub async fn ingest_file(
    worker: &DbWorker,
    input: IngestFileInput,
    deps: &IngestDependencies,
) -> Result<CommittedImport, CommitError> {
    let prepared = prepare_import(&input, deps)
        .await
        .map_err(CommitError::Refused)?;
    commit_prepared_import(worker, prepared).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            checksum_of(b""),
            "e3b0c44298fc1c149afbf4c8996fb924"
        );
        assert_eq!(
            checksum_of(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223"
        );
        let long = vec![b'a'; 1_000_000];
        assert_eq!(checksum_of(&long).len(), 32);
    }

    #[test]
    fn csv_conversion_matches_bun_semantics() {
        let (markdown, warnings) = csv_to_markdown("a,b\n1,2\n");
        assert_eq!(markdown, "| a | b |\n| --- | --- |\n| 1 | 2 |");
        assert!(warnings.is_empty());

        let (markdown, warnings) = csv_to_markdown("a,b\n\"unterminated,row");
        assert_eq!(markdown, "a,b\n\"unterminated,row");
        assert_eq!(warnings[0].code, "csv/parse_fallback");

        let rows = (0..config::CSV_TABLE_MAX_ROWS + 5)
            .map(|i| format!("r{i},v{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (_, warnings) = csv_to_markdown(&format!("name,value\n{rows}"));
        assert_eq!(warnings[0].code, "csv/truncated");
    }

    #[test]
    fn routing_defaults_follow_the_format_matrix() {
        let text = DetectedUpload::Text {
            format: DocumentFormat::Md,
            raw_text: "# x".to_string(),
            truncated: false,
        };
        let route = route_import(&text, "x.md", None, None);
        assert_eq!(route.intent, super::super::models::ImportIntent::Convert);
        assert_eq!(route.target_type, Some(PageType::Markdown));

        let html = DetectedUpload::Text {
            format: DocumentFormat::Html,
            raw_text: "<p>x</p>".to_string(),
            truncated: false,
        };
        let route = route_import(&html, "x.html", None, None);
        assert_eq!(route.target_type, Some(PageType::Html));
        assert!(route.warnings.iter().any(|w| w.code == "html_scripts_disabled"));

        let mismatch = DetectedUpload::Text {
            format: DocumentFormat::Txt,
            raw_text: "x".to_string(),
            truncated: false,
        };
        let route = route_import(&mismatch, "x.pdf", None, None);
        assert!(route.warnings.iter().any(|w| w.code == "extension_mismatch"));
    }

    #[test]
    fn png_structure_requires_ihdr_and_iend() {
        let mut png = PNG_SIGNATURE.to_vec();
        // IHDR length 13, type, 13 data bytes, crc
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        let mut ihdr = vec![0u8; 13];
        ihdr[0..4].copy_from_slice(&2u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&3u32.to_be_bytes());
        png.extend_from_slice(&ihdr);
        png.extend_from_slice(&[0, 0, 0, 0]);
        // IDAT
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(b"IDAT");
        png.push(0);
        png.extend_from_slice(&[0, 0, 0, 0]);
        // IEND
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0, 0, 0, 0]);
        assert!(png_valid(&png));
        assert_eq!(png_dimensions(&png), (Some(2), Some(3)));

        // Bare signature + junk is refused.
        let mut junk = PNG_SIGNATURE.to_vec();
        junk.extend_from_slice(b"junkjunkjunkjunkjunkjunkjunkjunk");
        assert!(!png_valid(&junk));
    }

    #[test]
    fn imported_titles_strip_extension_and_clamp() {
        assert_eq!(imported_note_title("note.md"), "note");
        assert_eq!(imported_note_title("  spaced.txt "), "spaced");
        assert_eq!(imported_note_title("no-extension"), "no-extension");
        assert_eq!(imported_note_title(".hidden"), ".hidden");
        assert_eq!(imported_note_title(&format!("{}.md", "a".repeat(300))).len(), 200);
    }

    #[test]
    fn original_names_are_cleaned_as_data() {
        assert_eq!(
            normalise_original_name("my\\shot .png"),
            Some("myshot .png".to_string())
        );
        assert_eq!(
            normalise_original_name("../../etc/passwd"),
            Some("....etcpasswd".to_string())
        );
        assert_eq!(normalise_original_name("   "), None);
        assert_eq!(normalise_original_name(&"x".repeat(200)).map(|n| n.len()), Some(120));
    }
}
