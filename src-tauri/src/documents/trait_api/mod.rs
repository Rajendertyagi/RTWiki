//! RTWiki-owned document parser boundary (plan §6.2, adjusted to the Bun
//! ingest contract).
//!
//! No third-party AST crosses this boundary: adapters convert library output
//! into [`ExtractedDocument`] (Markdown + flattened search text + images +
//! warnings carrying Bun's stable codes). Refusals are typed
//! [`DocumentParseError`]s whose `rejection_reason()` / `refusal_detail()`
//! return Bun's exact strings (`src/server/ingest/detect-upload.ts`,
//! `src/server/attachments/document-detect.ts`).
//!
//! Deviation from the plan sketch: `extract` also takes the detected
//! [`DocumentFormat`]. Byte-first detection (`detect.rs`) is authoritative
//! and lives in exactly one place, mirroring Bun's `detect-upload.ts`
//! principle — adapters must not re-detect.

mod error;
mod format;
mod limits;
mod parser;
mod text;
mod types;

pub use error::DocumentParseError;
pub use format::{normalise_mime_type, DocumentFormat};
pub use limits::ParseLimits;
pub use parser::{parse_document, DocumentParser, ExtractionWants};
pub use text::{flatten_search_text, is_js_whitespace, utf16_len, SearchTextFlattener};
pub use types::{
  DocumentMetadata, ExtractedDocument, ExtractedImage, ExtractionWarning, RefusalDetail,
};

#[cfg(test)]
mod tests;
