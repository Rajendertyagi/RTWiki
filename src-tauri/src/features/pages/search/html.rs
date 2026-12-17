use super::*;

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
pub(super) const SOURCE_SEPARATOR: &str = "\n\n";

/// First `max_units` UTF-16 code units of `s` (JS `.slice(0, n)`).
/// A split surrogate pair decodes lossily to U+FFFD; JS would keep a
/// lone surrogate, which a Rust `String` cannot represent. Only
/// reachable when a cap boundary falls inside an astral character.
pub(super) fn slice_utf16_units(s: &str, max_units: usize) -> String {
  if utf16_len(s) <= max_units {
    return s.to_string();
  }
  let units: Vec<u16> = s.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

/// `chunks.join(' ').replace(/\s+/g, ' ').trim()` with the JS `\s` set:
/// split on whitespace runs and rejoin with single spaces (which also
/// trims both ends, exactly as replace-then-trim does).
pub(super) fn collapse_js_whitespace(joined: &str) -> String {
  joined
    .split(is_js_whitespace)
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Reads one string field from a stored JSON object, or `''` for
/// malformed/legacy content (`readStringField`).
pub(super) fn read_string_field(stored_content: &str, key: &str) -> String {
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
pub(super) fn strip_markdown_inline_comments(markdown: &str) -> String {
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
/// Parsed once per process: the body selector is static, and re-parsing
/// it on every extraction was the audit's finding.
static BODY_SELECTOR: std::sync::OnceLock<scraper::Selector> = std::sync::OnceLock::new();

pub fn extract_searchable_html(html: &str) -> String {
  let document = scraper::Html::parse_document(html);
  let mut chunks: Vec<String> = Vec::new();
  let body_selector =
    BODY_SELECTOR.get_or_init(|| scraper::Selector::parse("body").expect("static selector is valid"));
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
