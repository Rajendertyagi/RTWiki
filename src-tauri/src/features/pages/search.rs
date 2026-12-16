//! Searchable-text extraction (Phase 3 task 6).
//!
//! Faithful port of `src/server/services/search-extraction.ts` plus the
//! shared Markdown comment scanner it delegates to
//! (`src/shared/markdown/inline-comments.ts`, with
//! `honorEscapes: true, blockComments: true` — the exact options the
//! server extractor passes). The output is the text stored in
//! `search_index.content` and matched by the repository's `LIKE` query;
//! the FTS5 table is never queried (preserved from Bun).
//!
//! Rules preserved exactly (see the Bun source for the rationale of
//! each): HTML pages index body text only, excluding `script`/`style`/
//! `template` subtrees, comments and head metadata, with entities
//! decoded by the parser; rich pages index prose/code/captions/tables
//! at every nesting level but never formula/diagram/mind-map source,
//! unknown block types, or the unsupported-block preservation payload;
//! Markdown pages index the source with `%%…%%` comments stripped
//! *before* the cap; diagram pages index nothing; code/render pages
//! index their `source`; file pages index display name + detected
//! format only. Caps count UTF-16 code units like JavaScript `.length`
//! and `.slice`: 100,000 per source, 200,000 for the composed row with
//! the page's own text first.

use super::models::{
  is_js_whitespace, parse_stored_json, release_stored_json, utf16_len, PageType,
  MAX_TEXT_SOURCE_CHARS, UNSUPPORTED_BLOCK_MARKER,
};
use serde_json::Value;

/// Per-source extraction cap (`SEARCH_EXTRACTION_MAX_CHARS`).
pub const SEARCH_EXTRACTION_MAX_CHARS: usize = MAX_TEXT_SOURCE_CHARS;

/// Ceiling on a page's whole searchable representation, page text plus
/// attached-document text (`SEARCH_INDEX_MAX_CHARS`).
pub const SEARCH_INDEX_MAX_CHARS: usize = 200_000;

/// Depth cap for the recursive block walk (`SEARCH_MAX_BLOCK_DEPTH`).
/// Past the cap nothing deeper is read; everything already collected
/// is kept. Real BlockNote nesting is a handful of levels.
pub const SEARCH_MAX_BLOCK_DEPTH: usize = 64;

/// Separator between composed sources, so a term cannot span the
/// boundary and match falsely.
const SOURCE_SEPARATOR: &str = "\n\n";

/// First `max_units` UTF-16 code units of `s` (JS `.slice(0, n)`).
/// A split surrogate pair decodes lossily to U+FFFD; JS would keep a
/// lone surrogate, which a Rust `String` cannot represent. Only
/// reachable when a cap boundary falls inside an astral character.
fn slice_utf16_units(s: &str, max_units: usize) -> String {
  if utf16_len(s) <= max_units {
    return s.to_string();
  }
  let units: Vec<u16> = s.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

/// `chunks.join(' ').replace(/\s+/g, ' ').trim()` with the JS `\s` set:
/// split on whitespace runs and rejoin with single spaces (which also
/// trims both ends, exactly as replace-then-trim does).
fn collapse_js_whitespace(joined: &str) -> String {
  joined
    .split(is_js_whitespace)
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Reads one string field from a stored JSON object, or `''` for
/// malformed/legacy content (`readStringField`).
fn read_string_field(stored_content: &str, key: &str) -> String {
  let Some(parsed) = parse_stored_json(stored_content) else {
    return String::new();
  };
  let value = parsed
    .as_object()
    .and_then(|obj| obj.get(key))
    .and_then(Value::as_str)
    .map(str::to_string)
    .unwrap_or_default();
  release_stored_json(parsed);
  value
}

// ---------------------------------------------------------------------------
// Markdown `%%…%%` comment stripping (shared scanner, server options)
// ---------------------------------------------------------------------------

/// Whether a character is ASCII punctuation — the set a backslash can
/// escape (`isAsciiPunctuation`).
fn is_ascii_punctuation(c: char) -> bool {
  let code = c as u32;
  (33..=47).contains(&code)
    || (58..=64).contains(&code)
    || (91..=96).contains(&code)
    || (123..=126).contains(&code)
}

/// Finds `%%…%%` comment spans (char offsets) in `[from, to]` of `text`.
/// Line-for-line port of `findInlineCommentSpans` with the server
/// extractor's options (`honorEscapes: true`, `blockComments: true`):
/// exactly `%%` opens, a closing run of exactly two `%` closes (any
/// other run length is content the scan continues past), first close
/// wins, empty `%%%%` counts, an unmatched inline opener is literal,
/// a candidate never crosses a line ending, an opener right after
/// another `%` is not attempted (except right after an escape pair),
/// and a line-start `%%` (≤3 leading spaces) opens a block span ending
/// at the next `%%` substring across lines or at the range end. The
/// per-line `deadUntil` horizon keeps the scan linear, as in Bun.
///
/// Offsets are Unicode scalar indices here vs UTF-16 units in Bun;
/// span boundaries sit on ASCII markers, so the stripped output string
/// is identical either way.
fn find_inline_comment_spans(
  text: &[char],
  from: usize,
  to: usize,
  honor_escapes: bool,
  block_comments: bool,
) -> Vec<(usize, usize)> {
  let start = from.min(text.len());
  let end = to.min(text.len());
  let mut spans = Vec::new();
  if end <= start {
    return spans;
  }

  let mut i = start;
  let mut after_escape = false;
  let mut dead_until = start;
  // Block-form line-start state, initialised from the character before
  // the range (and a short look-back over spaces), as in Bun.
  let mut at_line_start = start == 0 || text[start - 1] == '\n' || text[start - 1] == '\r';
  let mut spaces_at_line_start = 0usize;
  if !at_line_start {
    let mut k = start;
    while k > 0 && text[k - 1] == ' ' {
      k -= 1;
    }
    if k == 0 || text[k - 1] == '\n' || text[k - 1] == '\r' {
      at_line_start = true;
      spaces_at_line_start = start - k;
    }
  }

  while i < end {
    let ch = text[i];
    if ch == '\n' || ch == '\r' {
      dead_until = start;
      after_escape = false;
      at_line_start = true;
      spaces_at_line_start = 0;
      i += 1;
      continue;
    }
    if at_line_start && ch == ' ' {
      spaces_at_line_start += 1;
      i += 1;
      continue;
    }
    if block_comments
      && at_line_start
      && spaces_at_line_start <= 3
      && ch == '%'
      && i + 1 < end
      && text[i + 1] == '%'
    {
      // Block opener: single forward substring search for the closing
      // `%%`, across line endings. No closer in range means the span
      // runs to the range end (unclosed hides to EOF).
      let mut j = i + 2;
      let mut close_end = end;
      while j + 1 < end {
        if text[j] == '%' && text[j + 1] == '%' {
          close_end = j + 2;
          break;
        }
        j += 1;
      }
      spans.push((i, close_end));
      i = close_end;
      at_line_start = false;
      spaces_at_line_start = 0;
      dead_until = start;
      after_escape = false;
      continue;
    }
    at_line_start = false;
    if honor_escapes && ch == '\\' && i + 1 < end && is_ascii_punctuation(text[i + 1]) {
      // An escape outside a comment: the escaped character cannot open one.
      i += 2;
      after_escape = true;
      continue;
    }
    let can_open = !(i > 0 && text[i - 1] == '%' && !after_escape);
    after_escape = false;
    if !can_open || ch != '%' || i + 1 >= end || text[i + 1] != '%' {
      i += 1;
      continue;
    }

    if i < dead_until {
      // This line already failed a closing scan. The only opener that
      // can still succeed is a run of exactly four (empty comment).
      let mut k = i;
      while k < end && text[k] == '%' {
        k += 1;
      }
      if k - i == 4 {
        spans.push((i, k));
        i = k;
      } else {
        i += 1;
      }
      continue;
    }

    // Opener at i..i+1. Scan the content for a closing run of exactly two.
    let mut j = i + 2;
    let mut close_end: Option<usize> = None;
    let mut line_end = end;
    while j < end {
      let c = text[j];
      if c == '\n' || c == '\r' {
        line_end = j;
        break;
      }
      if c == '%' {
        let mut k = j;
        while k < end && text[k] == '%' {
          k += 1;
        }
        if k - j == 2 {
          close_end = Some(k);
          break;
        }
        // A mismatched run is content; the scan continues past it.
        j = k;
        continue;
      }
      j += 1;
    }

    if let Some(close) = close_end {
      spans.push((i, close));
      i = close;
    } else {
      // Unmatched on this line: record the horizon, rewind one
      // character (the renderer's `nok`), and re-read from there.
      dead_until = line_end;
      i += 1;
    }
  }
  spans
}

/// Removes every `%%…%%` comment span (inline and block forms) from
/// Markdown source before indexing, with the server extractor's
/// options. Runs on the raw source before any parsing, so a `%%…%%`
/// inside code is stripped too — the safe direction, recorded in Bun
/// deliberately (hidden text can never leak into the index).
fn strip_markdown_inline_comments(markdown: &str) -> String {
  let chars: Vec<char> = markdown.chars().collect();
  let spans = find_inline_comment_spans(&chars, 0, chars.len(), true, true);
  if spans.is_empty() {
    return markdown.to_string();
  }
  let mut out = String::new();
  let mut cursor = 0usize;
  for (from, to) in spans {
    out.extend(&chars[cursor..from]);
    cursor = to;
  }
  out.extend(&chars[cursor..]);
  out
}

// ---------------------------------------------------------------------------
// HTML extraction (parse5 equivalent via scraper/html5ever)
// ---------------------------------------------------------------------------

/// Elements whose entire subtree is invisible machinery, never readable
/// text (`EXCLUDED_ELEMENTS`).
const EXCLUDED_ELEMENTS: [&str; 3] = ["script", "style", "template"];

fn collect_html_text(root: scraper::ElementRef, out: &mut Vec<String>) {
  for node in root.descendants() {
    if let Some(text) = node.value().as_text() {
      // Ancestor check inlined (the node type is ego-tree's, reached
      // only through scraper's Deref): text under script/style/template
      // is machinery, never readable prose.
      let excluded = node.ancestors().any(|ancestor| {
        ancestor
          .value()
          .as_element()
          .map(|el| EXCLUDED_ELEMENTS.contains(&el.name()))
          .unwrap_or(false)
      });
      if !excluded {
        out.push(text.text.to_string());
      }
    }
  }
}

/// Extracts readable text from an HTML source string. Accepts full
/// documents and fragments alike: the parser wraps fragments in
/// synthetic html/head/body structure, and only body content is
/// collected, so head metadata (including `<title>`, which duplicates
/// the separately-indexed page title) is never double-counted. Entity
/// decoding is inherent to the parser: `&amp;` indexes as `&`.
/// Never throws on malformed HTML.
pub fn extract_searchable_html(html: &str) -> String {
  let document = scraper::Html::parse_document(html);
  let mut chunks: Vec<String> = Vec::new();
  let body_selector =
    scraper::Selector::parse("body").expect("static selector is valid");
  match document.select(&body_selector).next() {
    Some(body) => collect_html_text(body, &mut chunks),
    None => collect_html_text(document.root_element(), &mut chunks),
  }
  let joined = chunks.join(" ");
  slice_utf16_units(
    &collapse_js_whitespace(&joined),
    SEARCH_EXTRACTION_MAX_CHARS,
  )
}

// ---------------------------------------------------------------------------
// Rich (BlockNote JSON) extraction
// ---------------------------------------------------------------------------

fn beyond_depth_cap(depth: usize) -> bool {
  depth > SEARCH_MAX_BLOCK_DEPTH
}

/// Recursively collects readable text from an inline-content array.
/// Plain strings contribute themselves; objects contribute their
/// `text` (if a string) and recurse into array `content` (link marks).
fn collect_inline(items: &Value, out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  let Some(items) = items.as_array() else {
    return;
  };
  for item in items {
    match item {
      Value::String(s) => out.push(s.clone()),
      Value::Object(obj) => {
        if let Some(text) = obj.get("text").and_then(Value::as_str) {
          out.push(text.to_string());
        }
        if let Some(content) = obj.get("content") {
          if content.is_array() {
            collect_inline(content, out, depth + 1);
          }
        }
      }
      _ => {}
    }
  }
}

/// Prop names that are authored prose and therefore belong in the
/// index (`PROSE_PROP_NAMES`): only `caption`. Every other prop is a
/// URL or a style value and stays out.
const PROSE_PROP_NAMES: [&str; 1] = ["caption"];

/// Emits the readable text a block carries in its own `content`,
/// applying the per-type policy for ONE level. The preservation marker
/// is checked first and returns outright (before any caption is read):
/// a codeBlock holding the marker is `containUnknownBlocks()` output
/// and none of its payload is prose. Formula/diagram/mind-map source
/// and unknown types contribute nothing beyond a caption prop.
fn collect_own_block_text(block: &Value, out: &mut Vec<String>, depth: usize) {
  let Some(obj) = block.as_object() else {
    return;
  };
  let Some(block_type) = obj.get("type").and_then(Value::as_str) else {
    return;
  };
  let content = obj.get("content");

  if let Some(Value::String(s)) = content {
    if s.starts_with(UNSUPPORTED_BLOCK_MARKER) {
      return;
    }
  }
  if let Some(c @ Value::Array(_)) = content {
    let mut inline: Vec<String> = Vec::new();
    collect_inline(c, &mut inline, depth);
    if inline.join(" ").starts_with(UNSUPPORTED_BLOCK_MARKER) {
      return;
    }
  }

  if let Some(props) = obj.get("props").and_then(Value::as_object) {
    for name in PROSE_PROP_NAMES {
      if let Some(value) = props.get(name).and_then(Value::as_str) {
        if !value.is_empty() {
          out.push(value.to_string());
        }
      }
    }
  }

  match block_type {
    "paragraph" | "heading" | "quote" | "bulletListItem" | "numberedListItem"
    | "checkListItem" | "callout" => {
      if let Some(c) = content {
        collect_inline(c, out, depth);
      }
    }
    "codeBlock" => {
      // Both the stored PlainContent array form and the bare-string
      // partial form are read, so a real stored code block is findable.
      let mut inline: Vec<String> = Vec::new();
      match content {
        Some(Value::String(s)) => {
          if !s.is_empty() {
            inline.push(s.clone());
          }
        }
        Some(c @ Value::Array(_)) => collect_inline(c, &mut inline, depth),
        _ => {}
      }
      let text = inline.join(" ");
      if text.starts_with(UNSUPPORTED_BLOCK_MARKER) {
        return;
      }
      if !text.is_empty() {
        out.push(text);
      }
    }
    "table" => {
      // A table keeps its text in `content.rows[].cells[]`, not in
      // `children`. All three stored cell shapes are read: plain
      // string, bare inline array, and `{type:'tableCell', content}`.
      let Some(rows) = content
        .and_then(Value::as_object)
        .and_then(|o| o.get("rows"))
        .and_then(Value::as_array)
      else {
        return;
      };
      for row in rows {
        let Some(cells) = row
          .as_object()
          .and_then(|o| o.get("cells"))
          .and_then(Value::as_array)
        else {
          continue;
        };
        for cell in cells {
          match cell {
            Value::String(s) => out.push(s.clone()),
            Value::Array(_) => collect_inline(cell, out, depth + 1),
            Value::Object(cell_obj) => {
              if let Some(c) = cell_obj.get("content") {
                if c.is_array() {
                  collect_inline(c, out, depth + 1);
                }
              }
            }
            _ => {}
          }
        }
      }
    }
    // mathBlock / diagram / retired mindMap / any unknown type: skip source.
    _ => {}
  }
}

/// Descends into a block's child blocks (sub-lists and any nesting).
fn collect_child_blocks(children: Option<&Value>, out: &mut Vec<String>, depth: usize) {
  let Some(children) = children.and_then(Value::as_array) else {
    return;
  };
  for child in children {
    if child.is_object() {
      collect_block_text(child, out, depth);
    }
  }
}

/// Emits readable text for one block AND everything nested inside it,
/// mirroring the dashboard preview's traversal: own text first, then
/// `children` at depth+1. The per-type policy stays in
/// [`collect_own_block_text`] so it applies identically at every depth.
fn collect_block_text(block: &Value, out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  collect_own_block_text(block, out, depth);
  let children = block.as_object().and_then(|o| o.get("children"));
  collect_child_blocks(children, out, depth + 1);
}

/// Parses a canonical BlockNote document (array of blocks, or an object
/// whose `blocks` array holds them) and returns readable text only.
/// Total on malformed input: returns `''` so a corrupt page never
/// crashes indexing. JSON punctuation, internal props and the
/// preservation marker are never indexed.
pub fn extract_searchable_rich(stored_content: &str) -> String {
  let Some(data) = parse_stored_json(stored_content) else {
    return String::new();
  };
  let blocks: Option<&Vec<Value>> = if let Some(arr) = data.as_array() {
    Some(arr)
  } else if let Some(blocks) = data
    .as_object()
    .and_then(|o| o.get("blocks"))
    .and_then(Value::as_array)
  {
    Some(blocks)
  } else {
    None
  };
  let Some(blocks) = blocks else {
    release_stored_json(data);
    return String::new();
  };
  let mut chunks: Vec<String> = Vec::new();
  for block in blocks {
    if block.is_object() {
      collect_block_text(block, &mut chunks, 0);
    }
  }
  release_stored_json(data);
  slice_utf16_units(
    &collapse_js_whitespace(&chunks.join(" ")),
    SEARCH_EXTRACTION_MAX_CHARS,
  )
}

/// Resolves the text written into `search_index.content` for a page
/// write, per page type. Legacy/malformed content indexes as empty
/// rather than leaking JSON into search results; the title remains
/// searchable either way.
pub fn extract_searchable_content(page_type: &PageType, stored_content: &str) -> String {
  match page_type {
    // Dedicated Diagram pages: the Mermaid source is deliberately NOT
    // indexed — only the page title remains searchable.
    PageType::Diagram => String::new(),
    PageType::Html => {
      let Some(parsed) = parse_stored_json(stored_content) else {
        return String::new();
      };
      let html = parsed
        .as_object()
        .filter(|obj| {
          obj.get("version").map(|v| {
            v.as_i64() == Some(3) || v.as_f64() == Some(3.0)
          }).unwrap_or(false)
        })
        .and_then(|obj| obj.get("html"))
        .and_then(Value::as_str)
        .map(str::to_string);
      release_stored_json(parsed);
      match html {
        Some(html) => extract_searchable_html(&html),
        None => String::new(),
      }
    }
    PageType::Markdown => {
      let Some(parsed) = parse_stored_json(stored_content) else {
        return String::new();
      };
      let markdown = parsed
        .as_object()
        .and_then(|obj| obj.get("markdown"))
        .and_then(Value::as_str)
        .map(str::to_string);
      release_stored_json(parsed);
      match markdown {
        // Comments stripped first, so the cap counts visible text only.
        Some(md) => slice_utf16_units(
          &strip_markdown_inline_comments(&md),
          SEARCH_EXTRACTION_MAX_CHARS,
        ),
        None => String::new(),
      }
    }
    // Code Notes: the authored source is readable text; `language` is
    // metadata and deliberately not indexed as prose.
    PageType::Code => slice_utf16_units(
      &read_string_field(stored_content, "source"),
      SEARCH_EXTRACTION_MAX_CHARS,
    ),
    // File Notes: display name and detected format describe the
    // referenced attachment; the opaque URL is not indexed.
    PageType::File => {
      let parts: Vec<String> = [
        read_string_field(stored_content, "displayName"),
        read_string_field(stored_content, "detectedFormat"),
      ]
      .into_iter()
      .filter(|part| !part.is_empty())
      .collect();
      slice_utf16_units(&parts.join(" "), SEARCH_EXTRACTION_MAX_CHARS)
    }
    // Render Notes: the authored JSX source is readable text, indexed
    // as plain text, never executed.
    PageType::Render => slice_utf16_units(
      &read_string_field(stored_content, "source"),
      SEARCH_EXTRACTION_MAX_CHARS,
    ),
    // Rich pages: parse BlockNote JSON into readable text (never raw JSON).
    PageType::Rich => extract_searchable_rich(stored_content),
  }
}

/// A page's whole searchable representation: its own text, then the
/// text of every document it references, in reference order. The
/// page's own text is placed first and therefore always survives;
/// attachment text fills the remaining budget deterministically, so
/// re-indexing an unchanged page produces a byte-identical row.
/// Empty sources are skipped; truncation is by UTF-16 units.
pub fn compose_searchable_content(page_text: &str, attachment_texts: &[String]) -> String {
  let mut parts: Vec<String> = Vec::new();
  let mut length = 0usize;
  for source in std::iter::once(page_text).chain(attachment_texts.iter().map(String::as_str)) {
    if source.is_empty() {
      continue;
    }
    let separator = if parts.is_empty() {
      0
    } else {
      SOURCE_SEPARATOR.encode_utf16().count()
    };
    let source_len = utf16_len(source);
    if length + separator + source_len > SEARCH_INDEX_MAX_CHARS {
      let remaining = SEARCH_INDEX_MAX_CHARS - length - separator;
      if remaining > 0 {
        parts.push(slice_utf16_units(source, remaining));
      }
      break;
    }
    parts.push(source.to_string());
    length += separator + source_len;
  }
  parts.join(SOURCE_SEPARATOR)
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn rich(doc: &Value) -> String {
    extract_searchable_rich(&doc.to_string())
  }

  // --- HTML (mirrors tests/search-extraction.test.ts) ---

  #[test]
  fn html_indexes_visible_text_only() {
    assert_eq!(extract_searchable_html("<p>Hello World</p>"), "Hello World");
    let text = extract_searchable_html("<div class=\"x\"><b>Bold</b> and <i>italic</i></div>");
    assert_eq!(text, "Bold and italic");
    assert!(!text.contains('<') && !text.contains("div") && !text.contains("class"));
  }

  #[test]
  fn html_excludes_script_style_comments_and_templates() {
    assert_eq!(
      extract_searchable_html("<p>Visible</p><script>var secretToken = \"scriptonly\";</script>"),
      "Visible"
    );
    assert_eq!(
      extract_searchable_html("<style>.hiddenStyleProbe { color: red; }</style><p>Visible</p>"),
      "Visible"
    );
    assert_eq!(
      extract_searchable_html("<!-- commentOnlyMarker --><p>Visible</p>"),
      "Visible"
    );
    assert_eq!(
      extract_searchable_html("<template><span>templateOnlyMarker</span></template><p>Visible</p>"),
      "Visible"
    );
  }

  #[test]
  fn html_decodes_entities_and_skips_head() {
    assert_eq!(
      extract_searchable_html("<p>Tom &amp; Jerry &lt;3 &#65;&#66;</p>"),
      "Tom & Jerry <3 AB"
    );
    let text = extract_searchable_html(
      "<!DOCTYPE html><html><head><title>Doc Title</title><meta charset=\"utf-8\"></head><body><h1>Body Heading</h1><p>Body text</p></body></html>",
    );
    assert_eq!(text, "Body Heading Body text");
  }

  #[test]
  fn html_collapses_whitespace_tolerates_malformed_and_caps() {
    assert_eq!(
      extract_searchable_html("<p>Alpha</p>\n<p>Beta</p>\t\t<p>Gamma</p>"),
      "Alpha Beta Gamma"
    );
    let text = extract_searchable_html("<p>unclosed <div>messy <b>nesting");
    assert!(text.contains("unclosed") && text.contains("messy") && text.contains("nesting"));
    let huge = format!("<p>{}</p>", "word ".repeat(50_000));
    assert_eq!(
      utf16_len(&extract_searchable_html(&huge)),
      SEARCH_EXTRACTION_MAX_CHARS
    );
  }

  // --- Per-type resolution ---

  #[test]
  fn rich_content_never_indexes_raw_json() {
    let text = extract_searchable_content(
      &PageType::Rich,
      r#"[{"type":"paragraph","content":[{"type":"text","text":"rich words"}]}]"#,
    );
    assert_eq!(text, "rich words");
    assert!(!text.contains("\"type\"") && !text.contains("content"));
  }

  #[test]
  fn html_content_requires_canonical_v3() {
    let canonical = json!({
      "version": 3,
      "html": "<p>quantum entanglement</p><style>.x{}</style><script>console.log(\"jsOnly\")</script>",
      "jsEnabled": false
    })
    .to_string();
    let text = extract_searchable_content(&PageType::Html, &canonical);
    assert_eq!(text, "quantum entanglement");
    assert!(!text.contains("color") && !text.contains("jsOnly"));
    assert_eq!(
      extract_searchable_content(&PageType::Html, "<p>pre-canonical garbage</p>"),
      ""
    );
    assert_eq!(extract_searchable_content(&PageType::Html, "not json at all"), "");
    assert_eq!(
      extract_searchable_content(&PageType::Html, r#"{"version":1,"css":"only"}"#),
      ""
    );
  }

  #[test]
  fn diagram_code_file_render_resolution() {
    // Diagram source is deliberately not indexed.
    assert_eq!(
      extract_searchable_content(&PageType::Diagram, r#"{"version":1,"source":"graph TD"}"#),
      ""
    );
    // Code: source only, language metadata excluded.
    let code = json!({"version":1,"language":"rust","source":"fn main() {}"}).to_string();
    assert_eq!(
      extract_searchable_content(&PageType::Code, &code),
      "fn main() {}"
    );
    // File: displayName + detectedFormat, never the URL.
    let file = json!({
      "version":1,
      "attachmentUrl":"/api/attachments/secret-id/view",
      "displayName":"Quarterly Report",
      "detectedFormat":"pdf"
    })
    .to_string();
    let text = extract_searchable_content(&PageType::File, &file);
    assert_eq!(text, "Quarterly Report pdf");
    assert!(!text.contains("secret-id"));
    // Render: source as plain text.
    let render = json!({"version":1,"source":"export default () => <p>hi</p>"}).to_string();
    assert_eq!(
      extract_searchable_content(&PageType::Render, &render),
      "export default () => <p>hi</p>"
    );
    // Malformed stored content indexes empty for every typed branch.
    for ty in [PageType::Code, PageType::File, PageType::Render, PageType::Markdown] {
      assert_eq!(extract_searchable_content(&ty, "not json"), "");
    }
  }

  // --- Markdown comments (mirrors Bun M7a/M7a2 cases) ---

  fn markdown_index(md: &str) -> String {
    let stored = json!({"version":1,"markdown":md}).to_string();
    extract_searchable_content(&PageType::Markdown, &stored)
  }

  #[test]
  fn markdown_strips_inline_and_block_comments() {
    assert_eq!(markdown_index("Visible %%secret%% text"), "Visible  text");
    let block = markdown_index("Visible\n\n%%\nsecretblock\n%%\nAfter words");
    assert!(block.contains("Visible") && block.contains("After words"));
    assert!(!block.contains("secretblock") && !block.contains("%%"));
    let trailing = markdown_index("%%\nsecret\n%%trailingword here");
    assert!(trailing.contains("trailingword") && !trailing.contains("secret"));
    let unclosed = markdown_index("Visible\n\n%%\nsecretforever");
    assert!(unclosed.contains("Visible") && !unclosed.contains("secretforever"));
    assert_eq!(markdown_index("x %%a%b%% y"), "x  y");
  }

  #[test]
  fn markdown_keeps_literal_percents_and_escapes() {
    assert!(markdown_index("Literal \\%%x%% here").contains("%%x%%"));
    assert_eq!(markdown_index("50% off today"), "50% off today");
    assert_eq!(markdown_index("a %20 b"), "a %20 b");
    assert_eq!(markdown_index("unmatched %% here"), "unmatched %% here");
  }

  #[test]
  fn markdown_cap_applies_after_stripping() {
    let md = format!("%%{}%%visibletail", "x".repeat(SEARCH_EXTRACTION_MAX_CHARS + 1000));
    assert_eq!(markdown_index(&md), "visibletail");
  }

  // --- Rich extraction (mirrors Bun rich + nested suites) ---

  #[test]
  fn rich_collects_prose_types_and_link_text() {
    let doc = json!([
      {"type":"heading","props":{"level":1},"content":[{"type":"text","text":"Title Here"}]},
      {"type":"paragraph","content":[{"type":"text","text":"Body paragraph text"}]},
      {"type":"bulletListItem","content":[{"type":"text","text":"List item one"}]},
      {"type":"callout","props":{"variant":"warning"},"content":[{"type":"text","text":"Callout warning text"}]}
    ]);
    let text = rich(&doc);
    for needle in ["Title Here", "Body paragraph text", "List item one", "Callout warning text"] {
      assert!(text.contains(needle), "missing {needle} in {text}");
    }
    let linked = json!([{
      "type":"paragraph",
      "content":[
        {"type":"text","text":"See "},
        {"type":"link","content":[{"type":"text","text":"the documentation"}],"href":"https://example.com"},
        {"type":"text","text":" for details"}
      ]
    }]);
    assert_eq!(rich(&linked), "See the documentation for details");
  }

  #[test]
  fn rich_table_all_cell_shapes() {
    // Bare inline-array cells (partial/insert shape).
    let bare = json!([{
      "type":"table",
      "content":{"type":"tableContent","rows":[{"cells":[["Header A"],["Header B"]]},{"cells":[["Cell one"],["Cell two"]]}]}
    }]);
    let text = rich(&bare);
    for needle in ["Header A", "Header B", "Cell one", "Cell two"] {
      assert!(text.contains(needle), "missing {needle} in {text}");
    }
    // Stored tableCell shape.
    let cell = |t: &str| json!({"type":"tableCell","props":{},"content":[{"type":"text","text":t}]});
    let stored = json!([{
      "type":"table",
      "content":{"type":"tableContent","rows":[{"cells":[cell("Header A"),cell("Header B")]},{"cells":[cell("Cell one"),cell("Cell two")]}]}
    }]);
    assert_eq!(rich(&stored), "Header A Header B Cell one Cell two");
    // Link inside a cell contributes its text, never the href.
    let linked = json!([{
      "type":"table",
      "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"link","href":"https://example.com/spec","content":[{"type":"text","text":"the specification"}]}]}]}]}
    }]);
    let text = rich(&linked);
    assert!(text.contains("the specification") && !text.contains("example.com"));
  }

  #[test]
  fn rich_withholds_formula_diagram_unknown_and_marker_payloads() {
    let doc = json!([
      {"type":"mathBlock","content":"E = mc^2"},
      {"type":"diagram","content":"graph TD; A-->B"},
      {"type":"mindMap","content":"mindmap\n root"},
      {"type":"hologramBlock","content":[{"type":"text","text":"future prose"}]},
      {"type":"paragraph","content":[{"type":"text","text":"Visible prose only"}]}
    ]);
    let text = rich(&doc);
    assert_eq!(text, "Visible prose only");
    for banned in ["mc^2", "graph TD", "mindmap", "future prose"] {
      assert!(!text.contains(banned), "leaked {banned}");
    }
    // Marker payload withheld in both string and array forms.
    let marker_string = json!([
      {"type":"codeBlock","props":{"language":"json"},"content":"[unsupported block preserved below]\n{\"type\":\"futureBlock\"}"},
      {"type":"paragraph","content":[{"type":"text","text":"Real text"}]}
    ]);
    assert_eq!(rich(&marker_string), "Real text");
    let marker_array = json!([
      {"type":"paragraph","content":[{"type":"text","text":"Real prose."}]},
      {"type":"codeBlock","props":{"language":"json"},"content":[{"type":"text","text":"[unsupported block preserved below]\n{\"type\":\"futureBlock\"}"}]}
    ]);
    assert_eq!(rich(&marker_array), "Real prose.");
    // Array-form formula source is withheld too.
    let math_array = json!([
      {"type":"mathBlock","props":{},"content":[{"type":"text","text":"E=mc^2"}]}
    ]);
    assert_eq!(rich(&math_array), "");
  }

  #[test]
  fn rich_indexes_code_blocks_and_captions() {
    let string_form = json!([{"type":"codeBlock","props":{"language":"ts"},"content":"const x = 1"}]);
    assert!(rich(&string_form).contains("const x = 1"));
    let array_form = json!([{"type":"codeBlock","props":{"language":"ts"},"content":[{"type":"text","text":"const real = 1"}]}]);
    assert_eq!(rich(&array_form), "const real = 1");
    let captioned = json!([{"id":"i1","type":"image","props":{"url":"/api/attachments/x","caption":"Revenue by quarter, 2024"},"children":[]}]);
    let text = rich(&captioned);
    assert_eq!(text, "Revenue by quarter, 2024");
    assert!(!text.contains("attachments"), "URL must never be indexed");
  }

  #[test]
  fn rich_nested_blocks_tables_and_depth_cap() {
    // Text inside list children and a nested table.
    let doc = json!([{
      "type":"bulletListItem","props":{},
      "content":[{"type":"text","text":"Budget summary"}],
      "children":[{
        "type":"table","props":{},
        "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"text","text":"Region"}]}]},{"cells":[{"type":"tableCell","props":{},"content":[{"type":"text","text":"4100"}]}]}]},
        "children":[]
      }]
    }]);
    let text = rich(&doc);
    for needle in ["Budget summary", "Region", "4100"] {
      assert!(text.contains(needle), "missing {needle} in {text}");
    }
    // Several levels deep, exact join order.
    let deep = json!([{
      "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level one"}],
      "children":[{
        "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level two"}],
        "children":[{
          "type":"bulletListItem","props":{},"content":[{"type":"text","text":"level three"}],
          "children":[{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"level four marker"}],"children":[]}]
        }]
      }]
    }]);
    assert_eq!(rich(&deep), "level one level two level three level four marker");
    // Empty/text-free and malformed inputs.
    assert_eq!(extract_searchable_rich("not json at all"), "");
    assert_eq!(extract_searchable_rich(r#"{"blocks":"nope"}"#), "");
    assert_eq!(extract_searchable_rich(r#"[null, 7, "str", [{"no":"type"}]]"#), "");
    let empty = json!([
      {"type":"paragraph"},
      {"type":"paragraph","props":{},"content":[]},
      {"type":"divider","children":[]},
      {"type":"table","content":{},"children":[]}
    ]);
    assert_eq!(rich(&empty), "");
  }

  fn nested_list_json(wrapper_levels: usize, leaf_text: &str) -> String {
    // String-built (like Bun's helper) so depth is exact: leaf at depth
    // `wrapper_levels`, top-level block at depth 0.
    let mut node = format!(
      r#"{{"type":"bulletListItem","props":{{}},"content":[{{"type":"text","text":"{leaf_text}"}}],"children":[]}}"#
    );
    for level in (0..wrapper_levels).rev() {
      node = format!(
        r#"{{"type":"bulletListItem","props":{{}},"content":[{{"type":"text","text":"level {level} marker"}}],"children":[{node}]}}"#
      );
    }
    format!("[{node}]")
  }

  #[test]
  fn rich_depth_cap_boundary_matches_bun() {
    let at_cap = nested_list_json(SEARCH_MAX_BLOCK_DEPTH, "AT THE CAP");
    assert!(extract_searchable_rich(&at_cap).contains("AT THE CAP"));
    let past_cap = nested_list_json(SEARCH_MAX_BLOCK_DEPTH + 1, "PAST THE CAP");
    let text = extract_searchable_rich(&past_cap);
    assert!(text.contains("level 0 marker"));
    assert!(text.contains(&format!("level {SEARCH_MAX_BLOCK_DEPTH} marker")));
    assert!(!text.contains("PAST THE CAP"));
  }

  #[test]
  fn rich_pathological_depth_neither_crashes_nor_loses_outer_text() {
    // 100,000-deep nesting as a raw string (JSON.parse accepts it in
    // Bun; serde_json's iterative parser must too, and the capped walk
    // keeps only what it read within the cap).
    let open = r#"{"type":"bulletListItem","props":{},"content":[],"children":["#;
    let close = "]}";
    let outer = r#"{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"OUTER PROSE","styles":{}}],"children":["#;
    let leaf = r#"{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"UNREACHABLE","styles":{}}],"children":[]}"#;
    let stored = format!(
      "[{}{}{}{}]",
      outer,
      open.repeat(99_999),
      leaf,
      close.repeat(100_000)
    );
    assert_eq!(extract_searchable_rich(&stored), "OUTER PROSE");

    // Deeply nested inline link content likewise.
    let link = r#"{"type":"link","href":"https://example.com","content":["#;
    let inline_leaf = r#"{"type":"text","text":"INLINE CORE","styles":{}}"#;
    let inline_head = r#"{"type":"text","text":"INLINE OUTER","styles":{}}"#;
    let stored_inline = format!(
      r#"[{{"type":"paragraph","props":{{}},"content":[{inline_head},{link_open}{inline_leaf}{link_close}],"children":[]}}]"#,
      link_open = link.repeat(100_000),
      link_close = "]}".repeat(100_000)
    );
    assert_eq!(extract_searchable_rich(&stored_inline), "INLINE OUTER");
  }

  #[test]
  fn rich_caps_at_centralized_limit() {
    let doc = json!([{"type":"paragraph","content":[{"type":"text","text":"word ".repeat(50_000)}]}]);
    assert_eq!(utf16_len(&rich(&doc)), SEARCH_EXTRACTION_MAX_CHARS);
  }

  // --- Composition (mirrors tests/attachment-search.test.ts rules) ---

  #[test]
  fn compose_caps_total_with_page_text_first() {
    assert_eq!(compose_searchable_content("page", &[]), "page");
    assert_eq!(
      compose_searchable_content("page", &["doc one".to_string(), "doc two".to_string()]),
      "page\n\ndoc one\n\ndoc two"
    );
    // Empty sources are skipped without leaving separators behind.
    assert_eq!(
      compose_searchable_content("", &["only".to_string(), String::new()]),
      "only"
    );
    // Page text survives whole; attachment text truncates at the cap.
    let page = "p".repeat(SEARCH_INDEX_MAX_CHARS - 10);
    let composed = compose_searchable_content(&page, &["a".repeat(100)]);
    assert_eq!(utf16_len(&composed), SEARCH_INDEX_MAX_CHARS);
    assert!(composed.starts_with("pppp"));
    // Deterministic: identical inputs produce identical rows.
    let again = compose_searchable_content(&page, &["a".repeat(100)]);
    assert_eq!(composed, again);
  }
}
