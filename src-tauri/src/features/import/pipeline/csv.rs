//! CSV -> Markdown (csv-to-markdown.ts) for the import pipeline.

use crate::documents::text_csv;
use crate::features::import::models::IngestWarning;

/// Bounded CSV → Markdown table conversion (`csvToMarkdown`,
/// `csv-to-markdown.ts:89-109`): a malformed file falls back to its text with
/// a warning, and a file past the row cap is bounded with a warning.
///
/// The RFC-4180 parser, the cell escaper and the conversion are the one
/// shared implementation in `documents::text_csv`; this wrapper only maps
/// the extraction warnings onto the import pipeline's warning type.
pub fn csv_to_markdown(raw_text: &str) -> (String, Vec<IngestWarning>) {
  let (markdown, warnings) = text_csv::csv_to_markdown(raw_text);
  (
    markdown,
    warnings
      .into_iter()
      .map(|warning| IngestWarning::new(&warning.code, &warning.message))
      .collect(),
  )
}
