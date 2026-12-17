//! CSV -> Markdown (csv-to-markdown.ts).

use crate::core::config;
use crate::documents::text_csv::{escape_cell, parse_csv};
use crate::features::import::models::IngestWarning;

/// Bounded CSV → Markdown table conversion (`csvToMarkdown`,
/// `csv-to-markdown.ts:89-109`): a malformed file falls back to its text with
/// a warning, and a file past the row cap is bounded with a warning. The
/// RFC-4180 parser and the cell escaper are the one shared implementation in
/// `documents::text_csv`.
pub fn csv_to_markdown(raw_text: &str) -> (String, Vec<IngestWarning>) {
    let Some(parsed) = parse_csv(raw_text, config::CSV_TABLE_MAX_ROWS) else {
        return (
            raw_text.to_string(),
            vec![IngestWarning::new(
                "csv/parse_fallback",
                "This CSV could not be parsed as a table, so its text was imported unchanged. The original file is kept as an attachment.",
            )],
        );
    };
    let Some(header) = parsed.rows.first() else {
        return (raw_text.to_string(), Vec::new());
    };
    let mut warnings = Vec::new();
    if parsed.row_count > parsed.rows.len() {
        warnings.push(IngestWarning::new(
            "csv/truncated",
            "This spreadsheet has more rows than the table preview can show. The full file is kept as an attachment.",
        ));
    }
    let mut lines = Vec::with_capacity(parsed.rows.len());
    lines.push(format!(
        "| {} |",
        header.iter().map(|cell| escape_cell(cell)).collect::<Vec<_>>().join(" | ")
    ));
    lines.push(format!(
        "| {} |",
        header.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
    ));
    for cells in parsed.rows.iter().skip(1) {
        lines.push(format!(
            "| {} |",
            cells.iter().map(|cell| escape_cell(cell)).collect::<Vec<_>>().join(" | ")
        ));
    }
    (lines.join("\n"), warnings)
}
