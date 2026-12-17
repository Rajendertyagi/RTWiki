//! Bounded CSV → Markdown table conversion.

use crate::core::config;
use crate::documents::trait_api::ExtractionWarning;

/// Result of parsing a CSV file: the rows kept for rendering (at most the
/// caller's bound) plus the full row count, so truncation is still reported
/// exactly while late malformed input is still validated.
pub(crate) struct ParsedCsv {
    pub rows: Vec<Vec<String>>,
    pub row_count: usize,
}

/// Bounded CSV → Markdown table conversion. Exact port of
/// `csvToMarkdown` (`csv-to-markdown.ts:89-109`) including its warnings.
pub fn csv_to_markdown(raw_text: &str) -> (String, Vec<ExtractionWarning>) {
    let parsed = match parse_csv(raw_text, config::CSV_TABLE_MAX_ROWS) {
        None => {
            return (
                raw_text.to_string(),
                vec![ExtractionWarning::csv_parse_fallback()],
            )
        }
        Some(parsed) => parsed,
    };
    let header = match parsed.rows.first() {
        None => return (raw_text.to_string(), Vec::new()),
        Some(header) => header,
    };

    let mut warnings = Vec::new();
    if parsed.row_count > parsed.rows.len() {
        warnings.push(ExtractionWarning::csv_truncated());
    }

    let mut lines: Vec<String> = Vec::with_capacity(parsed.rows.len() + 1);
    lines.push(format!("| {} |", header.iter().map(|c| escape_cell(c)).collect::<Vec<_>>().join(" | ")));
    lines.push(format!(
        "| {} |",
        header.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
    ));
    for cells in parsed.rows.iter().skip(1) {
        lines.push(format!(
            "| {} |",
            cells.iter().map(|c| escape_cell(c)).collect::<Vec<_>>().join(" | ")
        ));
    }
    (lines.join("\n"), warnings)
}

/// Parses RFC-4180-style CSV. `None` means malformed. Exact port of
/// `parseCsv` (`csv-to-markdown.ts:22-82`): a quote inside an unquoted
/// field is malformed, an unterminated quote is malformed, and one
/// trailing empty row from a final newline is dropped.
///
/// Iterates the input by chars (no whole-input `Vec<char>` expansion) and
/// keeps at most `max_rows + 1` rows: the whole file is still validated,
/// but only the bounded prefix is stored. One caller-level row budget for
/// both the attachment and import converters keeps them identical.
pub(crate) fn parse_csv(text: &str, max_rows: usize) -> Option<ParsedCsv> {
    let cap = max_rows.saturating_add(1);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut row_len = 0usize;
    let mut row_single_empty = false;
    let mut field = String::new();
    let mut field_nonempty = false;
    let mut in_quotes = false;
    let mut row_count = 0usize;
    // Whether the current row is kept; decided once per row.
    let mut storing = cap > 0;
    let mut last_single_empty = false;
    let mut last_was_stored = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    if storing {
                        field.push('"');
                    }
                    field_nonempty = true;
                    continue;
                }
                in_quotes = false;
                continue;
            }
            if storing {
                field.push(ch);
            }
            field_nonempty = true;
            continue;
        }
        if ch == '"' {
            if field_nonempty {
                return None;
            }
            in_quotes = true;
            continue;
        }
        if ch == ',' {
            finish_cell(
                &mut row,
                &mut row_len,
                &mut row_single_empty,
                &mut field,
                &mut field_nonempty,
                storing,
            );
            continue;
        }
        if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            finish_cell(
                &mut row,
                &mut row_len,
                &mut row_single_empty,
                &mut field,
                &mut field_nonempty,
                storing,
            );
            last_single_empty = row_len == 1 && row_single_empty;
            row_count += 1;
            if storing {
                rows.push(std::mem::take(&mut row));
                last_was_stored = true;
            } else {
                last_was_stored = false;
            }
            row_len = 0;
            row_single_empty = false;
            storing = rows.len() < cap;
            continue;
        }
        if storing {
            field.push(ch);
        }
        field_nonempty = true;
    }

    if in_quotes {
        return None;
    }
    if field_nonempty || row_len > 0 {
        finish_cell(
            &mut row,
            &mut row_len,
            &mut row_single_empty,
            &mut field,
            &mut field_nonempty,
            storing,
        );
        last_single_empty = row_len == 1 && row_single_empty;
        row_count += 1;
        if storing {
            rows.push(row);
            last_was_stored = true;
        } else {
            last_was_stored = false;
        }
    }
    if last_single_empty {
        row_count -= 1;
        if last_was_stored {
            rows.pop();
        }
    }
    Some(ParsedCsv { rows, row_count })
}

/// Completes one cell of the current row.
#[allow(clippy::too_many_arguments)]
fn finish_cell(
    row: &mut Vec<String>,
    row_len: &mut usize,
    row_single_empty: &mut bool,
    field: &mut String,
    field_nonempty: &mut bool,
    storing: bool,
) {
    let cell_empty = !*field_nonempty;
    if *row_len == 0 {
        *row_single_empty = cell_empty;
    } else {
        *row_single_empty = false;
    }
    *row_len += 1;
    if storing {
        row.push(std::mem::take(field));
    } else {
        field.clear();
    }
    *field_nonempty = false;
}

/// Escapes a cell so it cannot break out of a Markdown table row. Exact port
/// of Bun's `escapeCell` (`csv-to-markdown.ts:85-87`): pipes first, then each
/// run of CR/LF collapses to one space. The one implementation is shared by
/// the attachment and import CSV converters.
pub(crate) fn escape_cell(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_newline_run = false;
    for ch in value.chars() {
        match ch {
            '|' => {
                out.push('\\');
                out.push('|');
                in_newline_run = false;
            }
            '\r' | '\n' => {
                if !in_newline_run {
                    out.push(' ');
                    in_newline_run = true;
                }
            }
            _ => {
                out.push(ch);
                in_newline_run = false;
            }
        }
    }
    out
}
