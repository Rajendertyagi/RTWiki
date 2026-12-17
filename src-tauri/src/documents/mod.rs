//! Pluggable document extraction boundary (plan §2.2 `documents/`).
//!
//! Detection is byte-first and lives in `detect.rs` exactly once; parsers
//! sit behind the `DocumentParser` trait in `trait_api.rs` so no
//! third-party AST reaches HTTP routes. Round A registers the anydoc
//! adapter (Office/ODF/RTF/EPUB) and the RTWiki-owned text/CSV handlers;
//! Round B adds the pdf_oxide adapter (PDF), the RTWiki-owned TEX handler,
//! and the ODG empty-extraction disposition (stored, never converted). Parses run in a worker
//! process (`worker.rs`) so the deadline is a hard kill, per plan §6.3.

pub mod anydoc;
pub mod detect;
pub mod odg;
pub mod pdf;
pub mod text_csv;
pub mod trait_api;
pub mod worker;

use trait_api::DocumentParser;

/// Every production parser, in dispatch order (first supporting wins).
pub fn all_parsers() -> Vec<Box<dyn DocumentParser>> {
  vec![
    Box::new(text_csv::TextCsvParser),
    Box::new(text_csv::TexParser),
    Box::new(anydoc::AnydocParser),
    Box::new(pdf::PdfParser),
    Box::new(odg::OdgParser),
  ]
}

/// Look up a production parser by its stable id (worker dispatch).
pub fn parser_by_id(id: &str) -> Option<Box<dyn DocumentParser>> {
  all_parsers().into_iter().find(|p| p.parser_id() == id)
}
