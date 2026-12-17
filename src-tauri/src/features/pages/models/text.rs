use super::*;

/// Length in UTF-16 code units — JavaScript `.length` (the search
/// extraction caps). Zod v4 string length counts code points instead;
/// see [`validate_title`].
pub fn utf16_len(s: &str) -> usize {
  s.encode_utf16().count()
}

/// True for the ECMAScript `\s` set (WhiteSpace + LineTerminator + BOM),
/// used by Bun's `/\s+/g` collapses and `String.prototype.trim`. The one
/// definition lives in the document text boundary; re-exported here so the
/// page/search code keeps its existing path.
/// `String.prototype.trim` with the JS whitespace set.
pub fn js_trim(s: &str) -> &str {
  s.trim_matches(is_js_whitespace)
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
