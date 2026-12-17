//! anydoc adapter (Phase 6 Round A selection).
//!
//! Selected by the frozen-corpus evaluation (`spikes/parser-phase6/`):
//! anydoc 0.2.5 led Office/ODF/RTF/EPUB on token-Dice similarity to the Bun
//! `officeparser` reference (1.000 on docx/xlsx/odt/ods/odp/rtf) with
//! embedded-image counts matching Bun, and its 144-package licence closure
//! contains no MPL-2.0/GPL (see the Round A report). PDF is deliberately
//! excluded here: pdf_oxide led PDF evaluation and its adapter lands in
//! Round B. Legacy DOC/XLS/PPT are excluded because Bun stores them
//! view-only with no extraction (Track A2) — detection handles them.
//!
//! anydoc's public API offers Markdown rendering and the document model as
//! separate calls, so extraction parses twice (model for text/images,
//! renderer for Markdown). The worker-process deadline bounds the cost.
//! Recoverable skips inside anydoc are logged, not structured (Round B
//! investigation: `lib.rs` states skipped-content events go through the
//! `log` facade and "are not a stable API"; the document model carries no
//! warnings field), so Bun's `parts_not_read` warning has no signal to
//! map from on this path — recorded as a known difference in the Phase 6
//! results block. The pdf_oxide adapter does map its structured
//! diagnostics (see `pdf.rs`).

mod facts;
mod markdown;
mod parser;

pub use parser::AnydocParser;

/// Image MIME types RTWiki stores (port of `ACCEPTED_IMAGE_FORMATS`,
/// `src/shared/attachments/image-formats.ts`). Embedded assets outside this
/// list are skipped and surfaced via `images_not_imported`, exactly as Bun's
/// `extractImages` does (`document-to-markdown.ts:110-115`).
const ACCEPTED_IMAGE_MIMES: &[&str] = &[
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/avif",
  "image/bmp",
];

#[cfg(test)]
mod tests;
