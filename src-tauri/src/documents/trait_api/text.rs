//! JS-semantics text helpers: UTF-16 length, the ECMAScript whitespace set
//! and search-text flattening.

/// Length in UTF-16 code units — JavaScript `.length` semantics, which is
/// what Bun's caps count (`document-detect.ts:500`, `detect-upload.ts:221`).
pub fn utf16_len(text: &str) -> usize {
  text.encode_utf16().count()
}

/// True for the ECMAScript `\s` set (WhiteSpace + LineTerminator + BOM),
/// the one definition used by every JS-semantics flatten/trim in the
/// backend (`/\s+/g` collapses, `String.prototype.trim`). Note this is
/// deliberately *not* Rust's `char::is_whitespace`: JS includes U+FEFF and
/// excludes U+0085.
pub fn is_js_whitespace(c: char) -> bool {
  matches!(
    c,
    '\u{0009}'
      | '\u{000A}'
      | '\u{000B}'
      | '\u{000C}'
      | '\u{000D}'
      | '\u{0020}'
      | '\u{00A0}'
      | '\u{1680}'
      | '\u{2000}'..='\u{200A}'
      | '\u{2028}'
      | '\u{2029}'
      | '\u{202F}'
      | '\u{205F}'
      | '\u{3000}'
      | '\u{FEFF}'
  )
}

/// Incremental form of [`flatten_search_text`]: feed raw text chunk by
/// chunk (a block at a time) and it keeps exactly the same cross-chunk
/// whitespace semantics as one concatenated string (a whitespace run
/// spanning two chunks still collapses to one space) while stopping at the
/// cap instead of materialising the full raw text first.
pub struct SearchTextFlattener {
  out: String,
  units: usize,
  pending_space: bool,
  truncated: bool,
  max_units: usize,
}

impl SearchTextFlattener {
  pub fn new(max_units: usize) -> Self {
    SearchTextFlattener {
      out: String::new(),
      units: 0,
      pending_space: false,
      truncated: false,
      max_units,
    }
  }

  /// Appends one raw chunk. Returns `false` once the cap is reached, so
  /// callers can stop walking the document.
  pub fn push_str(&mut self, raw: &str) -> bool {
    if self.truncated {
      return false;
    }
    for ch in raw.chars() {
      if is_js_whitespace(ch) {
        self.pending_space = !self.out.is_empty();
        continue;
      }
      let width = ch.len_utf16();
      let extra = if self.pending_space { 1 } else { 0 };
      if self.units + extra + width > self.max_units {
        self.truncated = true;
        return false;
      }
      if self.pending_space {
        self.out.push(' ');
        self.units += 1;
        self.pending_space = false;
      }
      self.out.push(ch);
      self.units += width;
    }
    true
  }

  /// The flattened text and whether the cap truncated it. Trailing
  /// whitespace is trimmed by Bun, so a pending space is not truncation.
  pub fn finish(self) -> (String, bool) {
    (self.out, self.truncated)
  }
}

/// Flatten text for the search index exactly as Bun does
/// (`.replace(/\s+/g, ' ').trim().slice(0, cap)`), returning the text and
/// whether the cap truncated it. Slicing stops at a char boundary at or
/// below the cap (JS can split a surrogate pair; Rust must not).
pub fn flatten_search_text(raw: &str, max_units: usize) -> (String, bool) {
  let mut flattener = SearchTextFlattener::new(max_units);
  flattener.push_str(raw);
  flattener.finish()
}
