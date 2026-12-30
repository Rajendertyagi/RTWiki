use crate::http::query::is_js_whitespace;

/// Length in UTF-16 code units — JavaScript `.length` (the search
/// extraction caps). Zod v4 string length counts code points instead;
/// see [`validate_title`].
pub fn utf16_len(s: &str) -> usize {
  s.encode_utf16().count()
}

/// `String.prototype.trim` with the ECMAScript whitespace set
/// ([`is_js_whitespace`], defined once in `http::query`).
pub fn js_trim(s: &str) -> &str {
  s.trim_matches(is_js_whitespace)
}

/// The first `max_units` UTF-16 code units of `s` (JS `.slice(0, n)`).
/// A split surrogate pair decodes lossily to U+FFFD; JS would keep a lone
/// surrogate, which a Rust `String` cannot represent. Only reachable when
/// a cap boundary falls inside an astral character.
pub(crate) fn first_utf16_units(s: &str, max_units: usize) -> String {
  if utf16_len(s) <= max_units {
    return s.to_string();
  }
  let units: Vec<u16> = s.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

/// The last `max_units` UTF-16 code units of `s` (JS `.slice(-n)`).
/// A split surrogate pair decodes lossily to U+FFFD; JS would keep a lone
/// surrogate, which a Rust `String` cannot represent. Only reachable when
/// a cap boundary falls inside an astral character.
pub(crate) fn last_utf16_units(s: &str, max_units: usize) -> String {
  let units: Vec<u16> = s.encode_utf16().collect();
  if units.len() <= max_units {
    return s.to_string();
  }
  let tail = &units[units.len() - max_units..];
  String::from_utf16_lossy(tail)
}

/// Truncates `s` to at most `max_units` UTF-16 code units without ever
/// splitting a surrogate pair or emitting `U+FFFD`. Used for persisted page
/// previews so Rust and TypeScript produce identical valid Unicode prefixes.
pub fn truncate_utf16_boundary(s: &str, max_units: usize) -> String {
  let mut units = 0usize;
  let mut end = 0usize;
  for (idx, ch) in s.char_indices() {
    let ch_units = ch.len_utf16();
    if units + ch_units > max_units {
      return s[..idx].to_string();
    }
    units += ch_units;
    end = idx + ch.len_utf8();
  }
  s[..end].to_string()
}

// ---------------------------------------------------------------------------
// UUID predicates
// ---------------------------------------------------------------------------

fn is_hex_ascii(b: u8) -> bool {
  b.is_ascii_hexdigit()
}

/// Loose hyphenated-UUID shape from `page-links.ts` (`UUID_PATTERN`):
/// 8-4-4-4-12 hex, case-insensitive, any version/variant nibble. Gates
/// new Markdown wiki links only; stored hrefs use the looser 8+ rule in
/// [`parse_internal_link_href`].
pub fn is_uuid(value: &str) -> bool {
  let b = value.as_bytes();
  if b.len() != 36 {
    return false;
  }
  for (i, &ch) in b.iter().enumerate() {
    match i {
      8 | 13 | 18 | 23 => {
        if ch != b'-' {
          return false;
        }
      }
      _ => {
        if !is_hex_ascii(ch) {
          return false;
        }
      }
    }
  }
  true
}

/// The Zod `.uuid()` rule used by the page DTO schemas (probed against
/// the installed Zod 4.6.7 build with `z.uuid()`): loose shape plus
/// version nibble `1`–`8` and variant nibble `8`/`9`/`a`/`b`
/// (case-insensitive), or the nil UUID, or the max UUID
/// `ffffffff-ffff-ffff-ffff-ffffffffffff` (lowercase only — the
/// pattern's max alternative is a literal, so the uppercase form is
/// rejected, as probed). This matches the captured `UUID_PATTERN`.
pub fn is_schema_uuid(value: &str) -> bool {
  if value == "00000000-0000-0000-0000-000000000000"
    || value == "ffffffff-ffff-ffff-ffff-ffffffffffff"
  {
    return true;
  }
  if !is_uuid(value) {
    return false;
  }
  let b = value.as_bytes();
  let version_ok = matches!(b[14], b'1'..=b'8');
  let variant_ok = matches!(b[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B');
  version_ok && variant_ok
}

// ---------------------------------------------------------------------------
// PageType
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn first_utf16_units_slices_like_js() {
    // BMP text: code units and code points coincide, caps are inclusive.
    assert_eq!(first_utf16_units("hello", 0), "");
    assert_eq!(first_utf16_units("hello", 3), "hel");
    assert_eq!(first_utf16_units("hello", 5), "hello");
    assert_eq!(first_utf16_units("hello", 99), "hello");
    assert_eq!(first_utf16_units("", 0), "");
    // A cap boundary inside an astral pair splits it: the lone surrogate
    // decodes lossily to U+FFFD, exactly as before the helper moved.
    let astral = "\u{1F600}x";
    assert_eq!(utf16_len(astral), 3);
    assert_eq!(first_utf16_units(astral, 1), "\u{FFFD}");
    assert_eq!(first_utf16_units(astral, 2), "\u{1F600}");
    assert_eq!(first_utf16_units(astral, 3), astral);
    // Exact pair boundaries keep whole characters.
    let two = "\u{1F600}\u{1F600}";
    assert_eq!(first_utf16_units(two, 2), "\u{1F600}");
    assert_eq!(first_utf16_units(two, 3), "\u{1F600}\u{FFFD}");
    assert_eq!(first_utf16_units(two, 4), two);
  }
}
