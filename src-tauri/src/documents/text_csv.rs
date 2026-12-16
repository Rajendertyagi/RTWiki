//! RTWiki-owned handlers for the signature-less formats (txt/md/html/csv).
//!
//! Port of Bun's behaviour: detection decodes the bytes (`decodeText`) and
//! `documentToMarkdown` passes signature-less text through unchanged
//! (`document-to-markdown.ts:199-202`); CSV goes through the bounded
//! `csvToMarkdown` table conversion (`csv-to-markdown.ts`, routed at
//! `ingest-file.ts:320-323`). HTML therefore keeps its raw markup as the
//! Markdown output — the stored HTML page (scripts disabled) is Phase 7's
//! concern, exactly as in Bun.

use crate::core::config;
use crate::documents::detect::decode_text;
use crate::documents::trait_api::{
  flatten_search_text, utf16_len, DocumentFormat, DocumentMetadata, DocumentParseError,
  DocumentParser, ExtractedDocument, ExtractionWarning, ParseLimits,
};

/// Parser for txt/md/html/csv. One parser, four formats: the handlers share
/// decoding and search-text flattening, and differ only in Markdown output.
pub struct TextCsvParser;

impl DocumentParser for TextCsvParser {
  fn parser_id(&self) -> &'static str {
    "text-csv"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    matches!(
      format,
      DocumentFormat::Txt
        | DocumentFormat::Md
        | DocumentFormat::Html
        | DocumentFormat::Csv
    )
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    let raw_text = decode_text(bytes);
    let truncated = utf16_len(&raw_text) > limits.max_text_source_chars;
    let (text, _) = flatten_search_text(&raw_text, limits.max_text_source_chars);

    let (markdown, warnings) = if format == DocumentFormat::Csv {
      csv_to_markdown(&raw_text)
    } else {
      // Bun's text branch refuses whitespace-only content at conversion
      // (document-to-markdown.ts:200). CSV is exempt: ingest routes it
      // through csvToMarkdown directly, which yields a table (or the raw
      // text) without a trim check.
      if raw_text.trim().is_empty() {
        return Err(DocumentParseError::ConversionFailed);
      }
      (raw_text.clone(), Vec::new())
    };

    Ok(ExtractedDocument {
      format,
      text,
      markdown: Some(markdown),
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings,
      truncated,
    })
  }
}

/// RTWiki-owned LaTeX text handler (Phase 6 Round B).
///
/// Bun treats TEX as a structured document: detection hints officeparser
/// from the reported type (`document-detect.ts:476`), and officeparser
/// extracts the body text — markup stripped, `\begin{document}` content
/// only (`parser-corpus-reference.json`, `sample.tex`: Markdown is
/// `SPIKE_TOKEN_TEX LaTeX body text.`, not the raw source). No selected
/// Rust parser covers TEX (anydoc/office_oxide/pdf_oxide have no TEX
/// format), so this handler reproduces the observable extraction:
/// document-body isolation, comment stripping, command arguments kept
/// (`\textbf{x}` → `x`), commands and environments dropped, escapes
/// unescaped. It is deliberately a text extractor, not a LaTeX engine:
/// macros defined in the source are not expanded.
pub struct TexParser;

impl DocumentParser for TexParser {
  fn parser_id(&self) -> &'static str {
    "tex"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    format == DocumentFormat::Tex
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    if format != DocumentFormat::Tex {
      return Err(DocumentParseError::UnsupportedType);
    }
    let raw_text = decode_text(bytes);
    let markdown = latex_to_text(document_body(&raw_text)).trim().to_string();
    if markdown.is_empty() {
      return Err(DocumentParseError::ConversionFailed);
    }
    let (text, truncated) = flatten_search_text(&markdown, limits.max_text_source_chars);
    Ok(ExtractedDocument {
      format,
      text,
      markdown: Some(markdown),
      metadata: DocumentMetadata::default(),
      images: Vec::new(),
      warnings: Vec::new(),
      truncated,
    })
  }
}

/// The `\begin{document} … \end{document}` body when present (the
/// preamble — class, packages, macro definitions — is not document
/// text), otherwise the whole source.
fn document_body(src: &str) -> &str {
  const BEGIN: &str = "\\begin{document}";
  const END: &str = "\\end{document}";
  match src.find(BEGIN) {
    Some(start) => {
      let after = &src[start + BEGIN.len()..];
      match after.find(END) {
        Some(end) => &after[..end],
        None => after,
      }
    }
    None => src,
  }
}

/// Commands whose braced argument is not body text.
const TEX_DROP_ARG_COMMANDS: &[&str] = &["begin", "end", "documentclass", "usepackage"];

/// Maximum nesting depth for recursive group processing. Deeper groups
/// are emitted unprocessed rather than recursing without bound on
/// hostile input (the worker deadline is the backstop).
const TEX_MAX_DEPTH: usize = 32;

fn latex_to_text(src: &str) -> String {
  let chars: Vec<char> = src.chars().collect();
  latex_process(&chars, 0)
}

fn latex_process(chars: &[char], depth: usize) -> String {
  let mut out = String::with_capacity(chars.len());
  let mut i = 0usize;
  while i < chars.len() {
    match chars[i] {
      '%' => {
        while i < chars.len() && chars[i] != '\n' {
          i += 1;
        }
      }
      '\\' => {
        i += 1;
        if i >= chars.len() {
          break;
        }
        let next = chars[i];
        if next.is_ascii_alphabetic() {
          let start = i;
          while i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '@') {
            i += 1;
          }
          let command: String = chars[start..i].iter().collect();
          if i < chars.len() && chars[i] == '*' {
            i += 1;
          }
          // A control word gobbles the following space run in LaTeX.
          while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
          }
          if i < chars.len() && chars[i] == '{' {
            let inner = capture_group(chars, &mut i, '{', '}');
            if TEX_DROP_ARG_COMMANDS.contains(&command.as_str()) {
              out.push('\n');
            } else if depth < TEX_MAX_DEPTH {
              let inner_chars: Vec<char> = inner.chars().collect();
              out.push_str(&latex_process(&inner_chars, depth + 1));
            } else {
              out.push_str(&inner);
            }
          } else if i < chars.len() && chars[i] == '[' {
            // Optional argument: not body text.
            let _ = capture_group(chars, &mut i, '[', ']');
          } else {
            match command.as_str() {
              "par" | "newline" | "linebreak" | "item" => out.push('\n'),
              _ => {}
            }
          }
        } else {
          i += 1;
          if next == '\\' {
            out.push('\n');
          } else {
            out.push(next);
          }
        }
      }
      '$' | '{' | '}' => i += 1,
      '~' => {
        out.push(' ');
        i += 1;
      }
      ch => {
        out.push(ch);
        i += 1;
      }
    }
  }
  out
}

/// Capture a balanced group starting at `chars[*i] == open`, advancing
/// `i` past the matching close. Returns the inner content (escapes
/// preserved for the recursive pass). Unbalanced input captures to the
/// end of the buffer.
fn capture_group(chars: &[char], i: &mut usize, open: char, close: char) -> String {
  let mut inner = String::new();
  let mut depth = 0usize;
  while *i < chars.len() {
    let ch = chars[*i];
    *i += 1;
    if ch == '\\' && *i < chars.len() {
      inner.push(ch);
      inner.push(chars[*i]);
      *i += 1;
      continue;
    }
    if ch == open {
      depth += 1;
      if depth > 1 {
        inner.push(ch);
      }
      continue;
    }
    if ch == close {
      depth -= 1;
      if depth == 0 {
        break;
      }
      inner.push(ch);
      continue;
    }
    inner.push(ch);
  }
  inner
}

/// Bounded CSV → Markdown table conversion. Exact port of
/// `csvToMarkdown` (`csv-to-markdown.ts:89-109`) including its warnings.
pub fn csv_to_markdown(raw_text: &str) -> (String, Vec<ExtractionWarning>) {
  let rows = match parse_csv(raw_text) {
    None => {
      return (
        raw_text.to_string(),
        vec![ExtractionWarning::csv_parse_fallback()],
      )
    }
    Some(rows) => rows,
  };
  let header = match rows.first() {
    None => return (raw_text.to_string(), Vec::new()),
    Some(header) => header,
  };

  let mut warnings = Vec::new();
  let bounded_len = rows.len().min(config::CSV_TABLE_MAX_ROWS + 1);
  if rows.len() > bounded_len {
    warnings.push(ExtractionWarning::csv_truncated());
  }
  let bounded = &rows[..bounded_len];

  let mut lines: Vec<String> = Vec::with_capacity(bounded_len + 1);
  lines.push(format!("| {} |", header.iter().map(|c| escape_cell(c)).collect::<Vec<_>>().join(" | ")));
  lines.push(format!(
    "| {} |",
    header.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
  ));
  for cells in &bounded[1..] {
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
      if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
        index += 1;
      }
      row.push(std::mem::take(&mut field));
      rows.push(std::mem::take(&mut row));
      index += 1;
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
  if let Some(last) = rows.last() {
    if last.len() == 1 && last[0].is_empty() {
      rows.pop();
    }
  }
  Some(rows)
}

/// Escapes a cell so it cannot break out of a Markdown table row
/// (`csv-to-markdown.ts:85-87`).
fn escape_cell(value: &str) -> String {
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

#[cfg(test)]
mod tests {
  use super::*;

  fn extract(format: DocumentFormat, bytes: &[u8]) -> Result<ExtractedDocument, DocumentParseError> {
    TextCsvParser.extract(bytes, format, &ParseLimits::default())
  }

  #[test]
  fn txt_and_md_pass_through_verbatim() {
    let doc = extract(DocumentFormat::Txt, b"line one\nline two\n").unwrap();
    assert_eq!(doc.markdown.as_deref(), Some("line one\nline two\n"));
    assert_eq!(doc.text, "line one line two");
    assert!(!doc.truncated);
    assert!(doc.warnings.is_empty());
  }

  #[test]
  fn html_keeps_raw_markup_as_markdown() {
    let html = b"<html><body><h1>Title</h1></body></html>\n";
    let doc = extract(DocumentFormat::Html, html).unwrap();
    assert_eq!(doc.markdown.as_deref(), Some(std::str::from_utf8(html).unwrap()));
  }

  #[test]
  fn whitespace_only_text_is_conversion_failed() {
    assert_eq!(
      extract(DocumentFormat::Txt, b"  \n\t ").unwrap_err(),
      DocumentParseError::ConversionFailed
    );
  }

  #[test]
  fn csv_becomes_a_bounded_table() {
    let doc = extract(DocumentFormat::Csv, b"name,value\nSPIKE,42\nsecond,row\n").unwrap();
    assert_eq!(
      doc.markdown.as_deref(),
      Some("| name | value |\n| --- | --- |\n| SPIKE | 42 |\n| second | row |")
    );
    assert!(doc.warnings.is_empty());
  }

  #[test]
  fn csv_quoting_and_escaping_match_bun() {
    let doc = extract(DocumentFormat::Csv, b"a,\"b|c\"\n\"x\"\"y\",z\n").unwrap();
    assert_eq!(
      doc.markdown.as_deref(),
      Some("| a | b\\|c |\n| --- | --- |\n| x\"y | z |")
    );
  }

  #[test]
  fn malformed_csv_falls_back_to_raw_text_with_warning() {
    // Quote inside an unquoted field.
    let doc = extract(DocumentFormat::Csv, b"a,b\nx\"y,z\n").unwrap();
    assert_eq!(doc.markdown.as_deref(), Some("a,b\nx\"y,z\n"));
    assert_eq!(doc.warnings.len(), 1);
    assert_eq!(doc.warnings[0].code, "csv/parse_fallback");
    // Unterminated quote.
    let doc = extract(DocumentFormat::Csv, b"a,\"b\n").unwrap();
    assert_eq!(doc.warnings[0].code, "csv/parse_fallback");
  }

  #[test]
  fn csv_past_the_row_cap_is_bounded_with_warning() {
    let mut csv = String::from("h\n");
    for i in 0..1005 {
      csv.push_str(&format!("r{i}\n"));
    }
    let doc = extract(DocumentFormat::Csv, csv.as_bytes()).unwrap();
    assert_eq!(doc.warnings.len(), 1);
    assert_eq!(doc.warnings[0].code, "csv/truncated");
    let lines = doc.markdown.unwrap().lines().count();
    // header + separator + 1000 data rows
    assert_eq!(lines, 1002);
  }

  #[test]
  fn empty_csv_yields_raw_text_without_warnings() {
    let (markdown, warnings) = csv_to_markdown("");
    assert_eq!(markdown, "");
    assert!(warnings.is_empty());
  }

  #[test]
  fn tex_extracts_document_body_like_bun() {
    // Corpus shape: preamble dropped, body text kept verbatim.
    let tex = b"\\documentclass{article}\n\\begin{document}\nSPIKE_TOKEN_TEX LaTeX body text.\n\\end{document}\n";
    let doc = TexParser
      .extract(tex, DocumentFormat::Tex, &ParseLimits::default())
      .unwrap();
    assert_eq!(doc.markdown.as_deref(), Some("SPIKE_TOKEN_TEX LaTeX body text."));
    assert_eq!(doc.text, "SPIKE_TOKEN_TEX LaTeX body text.");
    assert!(doc.warnings.is_empty());
  }

  #[test]
  fn tex_strips_commands_comments_and_environments() {
    let tex = "\\begin{document}Hello \\textbf{bold} and \\emph{em}. % a comment\nNext \\$5 \\& 10\\%.\n\\begin{itemize}\\item one\\end{itemize}\\end{document}";
    let doc = TexParser
      .extract(tex.as_bytes(), DocumentFormat::Tex, &ParseLimits::default())
      .unwrap();
    let markdown = doc.markdown.unwrap();
    assert!(markdown.contains("Hello bold and em."), "{markdown}");
    assert!(markdown.contains("Next $5 & 10%."), "{markdown}");
    assert!(markdown.contains("one"), "{markdown}");
    assert!(!markdown.contains('\\'), "{markdown}");
    assert!(!markdown.contains("comment"), "{markdown}");
    assert!(!markdown.contains("itemize"), "{markdown}");
  }

  #[test]
  fn tex_empty_body_is_conversion_failed() {
    assert_eq!(
      TexParser
        .extract(
          b"\\begin{document}\\end{document}",
          DocumentFormat::Tex,
          &ParseLimits::default()
        )
        .unwrap_err(),
      DocumentParseError::ConversionFailed
    );
    assert!(TexParser.supports(DocumentFormat::Tex));
    assert!(!TexParser.supports(DocumentFormat::Txt));
  }

  #[test]
  fn long_text_sets_truncated_and_caps_search_text() {
    let long = "a".repeat(100_001);
    let doc = extract(DocumentFormat::Txt, long.as_bytes()).unwrap();
    assert!(doc.truncated);
    assert_eq!(doc.text.encode_utf16().count(), 100_000);
  }
}
