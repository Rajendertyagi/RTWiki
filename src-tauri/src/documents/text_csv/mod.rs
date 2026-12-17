//! RTWiki-owned handlers for the signature-less formats (txt/md/html/csv).
//!
//! Port of Bun's behaviour: detection decodes the bytes (`decodeText`) and
//! `documentToMarkdown` passes signature-less text through unchanged
//! (`document-to-markdown.ts:199-202`); CSV goes through the bounded
//! `csvToMarkdown` table conversion (`csv-to-markdown.ts`, routed at
//! `ingest-file.ts:320-323`). HTML therefore keeps its raw markup as the
//! Markdown output — the stored HTML page (scripts disabled) is Phase 7's
//! concern, exactly as in Bun.

mod csv;
mod latex;
mod text;

pub use csv::csv_to_markdown;
pub(crate) use csv::{escape_cell, parse_csv};
pub use text::{TexParser, TextCsvParser};

#[cfg(test)]
mod tests;
