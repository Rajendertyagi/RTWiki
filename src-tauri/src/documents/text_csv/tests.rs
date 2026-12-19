use super::csv::{escape_cell, parse_csv};
use super::*;
use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, DocumentParser, ExtractedDocument, ParseLimits,
};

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
  assert_eq!(
    doc.markdown.as_deref(),
    Some(std::str::from_utf8(html).unwrap())
  );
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
fn escape_cell_matches_bun_pipe_and_newline_order() {
  // Bun: `value.replace(/\|/g, '\\|').replace(/[\r\n]+/g, ' ')` — the pipe is
  // escaped first, and it ends a newline run.
  assert_eq!(escape_cell("a\n|\nb"), "a \\| b");
  assert_eq!(escape_cell("a\r\n\r\nb"), "a b");
  assert_eq!(escape_cell("|x|"), "\\|x\\|");
  assert_eq!(escape_cell("plain"), "plain");
}

#[test]
fn parse_csv_validates_the_whole_file_but_keeps_bounded_rows() {
  // A malformed quote far past the row cap still refuses the file: only the
  // stored rows are bounded, not the validation.
  let mut late_bad = String::from("h\n");
  for i in 0..2_000 {
    late_bad.push_str(&format!("r{i},x\n"));
  }
  late_bad.push_str("bad\"quote,y\n");
  assert!(
    parse_csv(&late_bad, 5).is_none(),
    "late malformed quote must still fail"
  );

  // Row count is the full file's, while only the bounded prefix is stored.
  let mut many = String::from("h\n");
  for i in 0..2_000 {
    many.push_str(&format!("r{i}\n"));
  }
  let parsed = parse_csv(&many, 5).expect("well-formed");
  assert_eq!(parsed.row_count, 2_001);
  assert_eq!(parsed.rows.len(), 6);
  assert_eq!(parsed.rows[0], vec!["h".to_string()]);
  assert_eq!(parsed.rows[5], vec!["r4".to_string()]);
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
  assert_eq!(
    doc.markdown.as_deref(),
    Some("SPIKE_TOKEN_TEX LaTeX body text.")
  );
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
fn tex_handles_multibyte_text_without_char_buffers() {
  // char_indices-based processing must keep multibyte content intact and
  // still strip commands around it.
  let tex = "\\begin{document}café \\textbf{naïve} — fin\\end{document}";
  let doc = TexParser
    .extract(tex.as_bytes(), DocumentFormat::Tex, &ParseLimits::default())
    .unwrap();
  assert_eq!(doc.markdown.as_deref(), Some("café naïve — fin"));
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
