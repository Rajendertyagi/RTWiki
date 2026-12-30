//! Readable plain-text preview extraction for all seven RTWiki page types
//! (Stage 2 WP-2-B2).
//!
//! This module is the single Rust source of truth for `pages.preview_text`,
//! matching `src/web/features/pages/page-plain-text.ts` and
//! `src/web/util/page-preview-text.ts`:
//! - Depth-safe iterative JSON parsing via [`parse_stored_json`] /
//!   [`release_stored_json`].
//! - Explicit block/inline walk depth cap (`PREVIEW_MAX_BLOCK_DEPTH = 64`).
//! - ECMAScript `\s` whitespace semantics via [`is_js_whitespace`].
//! - Unicode-safe streaming UTF-16 truncation at `PREVIEW_MAX_CHARS = 120`
//!   code units (never splitting surrogate pairs).

use crate::features::pages::models::{
  parse_stored_json, release_stored_json, PageType, UNSUPPORTED_BLOCK_MARKER,
};
use crate::http::query::is_js_whitespace;
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

/// Default preview cap in UTF-16 code units (matches `pagePreviewText` default).
pub const PREVIEW_MAX_CHARS: usize = 120;

/// Maximum block/inline recursion depth (matches `PREVIEW_MAX_BLOCK_DEPTH = 64`).
pub const PREVIEW_MAX_BLOCK_DEPTH: usize = 64;

/// ECMAScript `\s` character class (`WhiteSpace` + `LineTerminator` + `U+FEFF`).
/// Deliberately excludes `U+0085` (NEL), which Rust's Unicode `\s` includes.
const JS_WS: &str = r"[\u{0009}\u{000A}\u{000B}\u{000C}\u{000D}\u{0020}\u{00A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

const SOURCE_ONLY_BLOCK_TYPES: [&str; 3] = ["mathBlock", "diagram", "hologramBlock"];
const PROSE_PROP_NAMES: [&str; 1] = ["caption"];

struct HtmlRegexes {
  script: Regex,
  style: Regex,
  tag: Regex,
  nbsp: Regex,
  amp: Regex,
  lt: Regex,
  gt: Regex,
}

static HTML_REGEXES: OnceLock<HtmlRegexes> = OnceLock::new();

fn html_regexes() -> &'static HtmlRegexes {
  HTML_REGEXES.get_or_init(|| HtmlRegexes {
    // Explicit ASCII case classes match JavaScript `/gi` (without `/u`), which
    // does not fold Unicode characters such as `ſ` (U+017F) into ASCII `s`.
    script: Regex::new(r"(?s)<[sS][cC][rR][iI][pP][tT].*?</[sS][cC][rR][iI][pP][tT]>")
      .expect("valid script regex"),
    style: Regex::new(r"(?s)<[sS][tT][yY][lL][eE].*?</[sS][tT][yY][lL][eE]>")
      .expect("valid style regex"),
    tag: Regex::new(r"<[/!a-zA-Z][^>]*>?").expect("valid html tag regex"),
    nbsp: Regex::new(r"&[nN][bB][sS][pP];").expect("valid nbsp regex"),
    amp: Regex::new(r"&[aA][mM][pP];").expect("valid amp regex"),
    lt: Regex::new(r"&[lL][tT];").expect("valid lt regex"),
    gt: Regex::new(r"&[gG][tT];").expect("valid gt regex"),
  })
}

struct MarkdownRegexes {
  fenced_code: Regex,
  inline_code: Regex,
  heading: Regex,
  blockquote: Regex,
  unordered_list: Regex,
  ordered_list: Regex,
  image: Regex,
  link: Regex,
  emphasis: Regex,
  horizontal_rule: Regex,
  stray_punct: Regex,
}

static MARKDOWN_REGEXES: OnceLock<MarkdownRegexes> = OnceLock::new();

fn markdown_regexes() -> &'static MarkdownRegexes {
  MARKDOWN_REGEXES.get_or_init(|| MarkdownRegexes {
    fenced_code: Regex::new(r"(?s)```.*?```").expect("valid fenced code regex"),
    inline_code: Regex::new(r"`([^`]+)`").expect("valid inline code regex"),
    heading: Regex::new(&format!(r"(?m)^#{{1,6}}{JS_WS}+")).expect("valid heading regex"),
    blockquote: Regex::new(&format!(r"(?m)^{JS_WS}*>{JS_WS}?")).expect("valid blockquote regex"),
    unordered_list: Regex::new(&format!(r"(?m)^{JS_WS}*[-*+]{JS_WS}+"))
      .expect("valid unordered list regex"),
    ordered_list: Regex::new(&format!(r"(?m)^{JS_WS}*[0-9]+\.{JS_WS}+"))
      .expect("valid ordered list regex"),
    image: Regex::new(r"!\[[^\]]*\]\([^)]*\)").expect("valid image regex"),
    link: Regex::new(r"\[([^\]]+)\]\([^)]*\)").expect("valid link regex"),
    emphasis: Regex::new(r"[*_~]{1,3}([^*_~]+)[*_~]{1,3}").expect("valid emphasis regex"),
    horizontal_rule: Regex::new(&format!(r"(?m)^{JS_WS}*([-*_]){{3,}}{JS_WS}*$"))
      .expect("valid horizontal rule regex"),
    stray_punct: Regex::new(r"[#*_~`>]").expect("valid stray punctuation regex"),
  })
}

/// Normalises whitespace identically to JavaScript `text.replace(/\s+/g, ' ').trim()`
/// and optionally streams directly up to `max_utf16_units` UTF-16 code units
/// without splitting surrogate pairs or allocating the full collapsed document.
fn collapse_and_truncate_js_whitespace(input: &str, max_utf16_units: Option<usize>) -> String {
  if max_utf16_units == Some(0) {
    return String::new();
  }
  let mut out =
    String::with_capacity(max_utf16_units.map_or(input.len(), |limit| limit.min(input.len())));
  let mut units = 0usize;
  let mut has_token = false;

  for token in input
    .split(is_js_whitespace)
    .filter(|part| !part.is_empty())
  {
    if has_token {
      if let Some(limit) = max_utf16_units {
        if units + 1 > limit {
          break;
        }
      }
      out.push(' ');
      units += 1;
    }
    for ch in token.chars() {
      let ch_units = ch.len_utf16();
      if let Some(limit) = max_utf16_units {
        if units + ch_units > limit {
          return out;
        }
      }
      out.push(ch);
      units += ch_units;
    }
    has_token = true;
  }

  out
}

fn beyond_depth_cap(depth: usize) -> bool {
  depth > PREVIEW_MAX_BLOCK_DEPTH
}

fn append_inline_text(items: &Value, out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  let Some(items) = items.as_array() else {
    return;
  };
  for item in items {
    match item {
      Value::String(s) => {
        if !s.is_empty() {
          out.push(s.clone());
        }
      }
      Value::Object(obj) => {
        if let Some(text) = obj.get("text").and_then(Value::as_str) {
          if !text.is_empty() {
            out.push(text.to_string());
          }
        }
        if let Some(content @ Value::Array(_)) = obj.get("content") {
          append_inline_text(content, out, depth + 1);
        }
      }
      _ => {}
    }
  }
}

fn is_preservation_payload(content: Option<&Value>) -> bool {
  match content {
    Some(Value::String(s)) => s.starts_with(UNSUPPORTED_BLOCK_MARKER),
    Some(c @ Value::Array(_)) => {
      let mut joined = Vec::new();
      append_inline_text(c, &mut joined, 0);
      joined.join(" ").starts_with(UNSUPPORTED_BLOCK_MARKER)
    }
    _ => false,
  }
}

fn append_table_text(content: &Value, out: &mut Vec<String>, depth: usize) {
  let Some(rows) = content
    .as_object()
    .and_then(|obj| obj.get("rows"))
    .and_then(Value::as_array)
  else {
    return;
  };
  for row in rows {
    let Some(cells) = row
      .as_object()
      .and_then(|obj| obj.get("cells"))
      .and_then(Value::as_array)
    else {
      continue;
    };
    for cell in cells {
      match cell {
        Value::String(s) => {
          if !s.is_empty() {
            out.push(s.clone());
          }
        }
        Value::Array(_) => append_inline_text(cell, out, depth + 1),
        Value::Object(obj) => match obj.get("content") {
          Some(inner @ Value::Array(_)) => append_inline_text(inner, out, depth + 1),
          Some(Value::String(inner)) if !inner.is_empty() => out.push(inner.clone()),
          _ => {}
        },
        _ => {}
      }
    }
  }
}

fn text_from_blocks(blocks: &[Value], out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  for block in blocks {
    let Some(node) = block.as_object() else {
      continue;
    };

    // Preservation payloads are checked first and skipped outright (including children).
    if is_preservation_payload(node.get("content")) {
      continue;
    }

    if let Some(text) = node.get("text").and_then(Value::as_str) {
      if !text.is_empty() {
        out.push(text.to_string());
      }
    }

    if let Some(props) = node.get("props").and_then(Value::as_object) {
      for name in PROSE_PROP_NAMES {
        if let Some(value) = props.get(name).and_then(Value::as_str) {
          if !value.is_empty() {
            out.push(value.to_string());
          }
        }
      }
    }

    let is_source_only = node
      .get("type")
      .and_then(Value::as_str)
      .is_some_and(|t| SOURCE_ONLY_BLOCK_TYPES.contains(&t));
    if !is_source_only {
      match node.get("content") {
        Some(c @ Value::Array(_)) => append_inline_text(c, out, depth),
        Some(Value::String(s)) if !s.is_empty() => out.push(s.clone()),
        Some(c @ Value::Object(_)) => append_table_text(c, out, depth + 1),
        _ => {}
      }
    }

    if let Some(children) = node.get("children").and_then(Value::as_array) {
      text_from_blocks(children, out, depth + 1);
    }
  }
}

fn rich_plain_text(content: &str, max_utf16_units: Option<usize>) -> String {
  if content.is_empty() {
    return String::new();
  }
  let Some(parsed) = parse_stored_json(content) else {
    return String::new();
  };
  let mut chunks = Vec::new();
  if let Some(blocks) = parsed.as_array() {
    text_from_blocks(blocks, &mut chunks, 0);
  }
  release_stored_json(parsed);
  collapse_and_truncate_js_whitespace(&chunks.join(" "), max_utf16_units)
}

fn strip_html_tags(html: &str, max_utf16_units: Option<usize>) -> String {
  let re = html_regexes();
  let s = re.script.replace_all(html, " ");
  let s = re.style.replace_all(&s, " ");
  let s = re.tag.replace_all(&s, " ");
  let s = if s.contains('&') {
    let s = re.nbsp.replace_all(&s, " ");
    let s = re.amp.replace_all(&s, "&");
    let s = re.lt.replace_all(&s, "<");
    let s = re.gt.replace_all(&s, ">");
    std::borrow::Cow::Owned(s.into_owned())
  } else {
    s
  };
  let s = if s.contains('<') {
    re.tag.replace_all(&s, " ")
  } else {
    s
  };
  collapse_and_truncate_js_whitespace(&s, max_utf16_units)
}

fn html_plain_text(content: &str, max_utf16_units: Option<usize>) -> String {
  if content.is_empty() {
    return String::new();
  }
  let Some(parsed) = parse_stored_json(content) else {
    return String::new();
  };
  let html = parsed
    .as_object()
    .filter(|obj| {
      obj
        .get("version")
        .is_some_and(|v| v.as_i64() == Some(3) || v.as_f64() == Some(3.0))
    })
    .and_then(|obj| obj.get("html"))
    .and_then(Value::as_str)
    .map(str::to_string);
  release_stored_json(parsed);
  match html {
    Some(raw) => strip_html_tags(&raw, max_utf16_units),
    None => String::new(),
  }
}

fn normalize_js_line_terminators(input: &str) -> std::borrow::Cow<'_, str> {
  if !input.contains(['\r', '\u{2028}', '\u{2029}']) {
    return std::borrow::Cow::Borrowed(input);
  }
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '\r' | '\u{2028}' | '\u{2029}' => out.push('\n'),
      _ => out.push(ch),
    }
  }
  std::borrow::Cow::Owned(out)
}

fn markdown_to_plain_text(md: &str, max_utf16_units: Option<usize>) -> String {
  let re = markdown_regexes();
  // Rust's `(?m)` only treats `\n` as a line terminator, whereas ECMAScript
  // `/m` treats `\n`, `\r`, `\u{2028}`, and `\u{2029}` as line terminators.
  // 1-for-1 normalization preserves exact `^`/`$` boundaries and `\s?` steps.
  let normalized = normalize_js_line_terminators(md);
  let s = re.fenced_code.replace_all(&normalized, " ");
  let s = re.inline_code.replace_all(&s, "$1");
  let s = re.heading.replace_all(&s, "");
  let s = re.blockquote.replace_all(&s, "");
  let s = re.unordered_list.replace_all(&s, "");
  let s = re.ordered_list.replace_all(&s, "");
  let s = re.image.replace_all(&s, "");
  let s = re.link.replace_all(&s, "$1");
  let s = re.emphasis.replace_all(&s, "$1");
  let s = re.horizontal_rule.replace_all(&s, " ");
  let s = re.stray_punct.replace_all(&s, " ");
  collapse_and_truncate_js_whitespace(&s, max_utf16_units)
}

fn markdown_plain_text(content: &str, max_utf16_units: Option<usize>) -> String {
  if content.is_empty() {
    return String::new();
  }
  let Some(parsed) = parse_stored_json(content) else {
    return String::new();
  };
  let md = parsed
    .as_object()
    .and_then(|obj| obj.get("markdown"))
    .and_then(Value::as_str)
    .map(str::to_string);
  release_stored_json(parsed);
  match md {
    Some(raw) => markdown_to_plain_text(&raw, max_utf16_units),
    None => String::new(),
  }
}

fn source_field_plain_text(content: &str, max_utf16_units: Option<usize>) -> String {
  if content.is_empty() {
    return String::new();
  }
  let Some(parsed) = parse_stored_json(content) else {
    return String::new();
  };
  let source = parsed
    .as_object()
    .and_then(|obj| obj.get("source"))
    .and_then(Value::as_str)
    .map(str::to_string);
  release_stored_json(parsed);
  match source {
    Some(raw) => collapse_and_truncate_js_whitespace(&raw, max_utf16_units),
    None => String::new(),
  }
}

fn file_plain_text(content: &str, max_utf16_units: Option<usize>) -> String {
  if content.is_empty() {
    return String::new();
  }
  let Some(parsed) = parse_stored_json(content) else {
    return String::new();
  };
  let mut parts = Vec::new();
  if let Some(obj) = parsed.as_object() {
    if let Some(display_name) = obj.get("displayName").and_then(Value::as_str) {
      if !display_name.is_empty() {
        parts.push(display_name.to_string());
      }
    }
    if let Some(detected_format) = obj.get("detectedFormat").and_then(Value::as_str) {
      if !detected_format.is_empty() {
        parts.push(detected_format.to_string());
      }
    }
  }
  release_stored_json(parsed);
  collapse_and_truncate_js_whitespace(&parts.join(" "), max_utf16_units)
}

fn extract_page_text_inner(
  page_type: PageType,
  content: &str,
  max_utf16_units: Option<usize>,
) -> String {
  match page_type {
    PageType::Rich => rich_plain_text(content, max_utf16_units),
    PageType::Html => html_plain_text(content, max_utf16_units),
    PageType::Markdown => markdown_plain_text(content, max_utf16_units),
    PageType::Code => source_field_plain_text(content, max_utf16_units),
    PageType::File => file_plain_text(content, max_utf16_units),
    PageType::Render => source_field_plain_text(content, max_utf16_units),
    PageType::Diagram => String::new(),
  }
}

/// Full plain-text reduction of a page's stored content (untruncated).
/// Matches `pagePlainText` in `src/web/util/page-preview-text.ts`.
pub fn extract_page_plain_text(page_type: PageType, content: &str) -> String {
  extract_page_text_inner(page_type, content, None)
}

/// Truncated plain-text preview for `pages.preview_text` (default 120 UTF-16
/// code units, Unicode-safe boundary).
pub fn extract_page_preview_text(page_type: PageType, content: &str) -> String {
  extract_page_preview_text_with_limit(page_type, content, PREVIEW_MAX_CHARS)
}

/// Truncated plain-text preview with an explicit UTF-16 unit cap.
pub fn extract_page_preview_text_with_limit(
  page_type: PageType,
  content: &str,
  max_chars: usize,
) -> String {
  extract_page_text_inner(page_type, content, Some(max_chars))
}

/// Parses `page_type` leniently for migration backfills; unknown types degrade
/// to `""` without failing the migration.
pub fn extract_page_preview_text_for_type_str(page_type: &str, content: &str) -> String {
  match PageType::parse(page_type) {
    Ok(pt) => extract_page_preview_text(pt, content),
    Err(_) => String::new(),
  }
}
