//! Query-string helpers with Hono's `c.req.query` semantics: the first
//! value for a name wins, `+` decodes to a space, and a malformed percent
//! escape stays literal.
//!
//! This is the one definition for the whole backend. The pages, attachments
//! and schedule routes all parse their query strings through [`query_first`],
//! and the JS-semantics numeric helpers (`js_number`, `is_integer` and the
//! [`is_js_whitespace`] set they trim with) live here too instead of in a
//! feature slice.

/// `URLSearchParams`-style percent decoding.
pub fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| -> Option<u8> {
          match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
          }
        };
        match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
          (Some(hi), Some(lo)) => {
            out.push(hi * 16 + lo);
            i += 3;
          }
          _ => {
            out.push(bytes[i]);
            i += 1;
          }
        }
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

/// The first value of `name` in a raw query string, decoded, or `None`.
pub fn query_first(query: Option<&str>, name: &str) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == name {
      return Some(percent_decode(value));
    }
  }
  None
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
      | '\u{2000}'
      ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
  )
}

/// JS `Number(raw)` for the pagination parameters
/// (`pages.ts:110-111`, `attachment-routes.ts:326-327`): whitespace-trimmed,
/// empty is 0, `0x`/`0b`/`0o` literals accepted, anything unparseable is NaN
/// (which the integer check then refuses).
pub fn js_number(raw: &str) -> f64 {
  let trimmed = raw.trim_matches(is_js_whitespace);
  if trimmed.is_empty() {
    return 0.0;
  }
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
  }
  trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// JS `Number.isInteger` over the `f64` [`js_number`] produces.
pub fn is_integer(value: f64) -> bool {
  value.is_finite() && value.fract() == 0.0
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn first_value_wins_and_decodes_like_url_search_params() {
    assert_eq!(
      query_first(Some("file=a&file=b"), "file"),
      Some("a".to_string())
    );
    assert_eq!(
      query_first(Some("x=1&file=rtwiki-backup-daily"), "file"),
      Some("rtwiki-backup-daily".to_string())
    );
    assert_eq!(query_first(Some("file"), "file"), Some(String::new()));
    assert_eq!(query_first(Some("file="), "file"), Some(String::new()));
    assert_eq!(query_first(Some("other=1"), "file"), None);
    assert_eq!(query_first(None, "file"), None);
  }

  #[test]
  fn plus_and_percent_escapes_decode_malformed_ones_stay_literal() {
    assert_eq!(
      query_first(Some("file=a+b%20c"), "file"),
      Some("a b c".to_string())
    );
    assert_eq!(
      query_first(Some("file=%72twiki"), "file"),
      Some("rtwiki".to_string())
    );
    assert_eq!(
      query_first(Some("file=100%"), "file"),
      Some("100%".to_string())
    );
    assert_eq!(
      query_first(Some("file=%zz"), "file"),
      Some("%zz".to_string())
    );
    assert_eq!(percent_decode("caf%C3%A9"), "café");
  }

  #[test]
  fn js_number_matches_bun_pagination_parsing() {
    assert_eq!(js_number("10"), 10.0);
    assert_eq!(js_number(""), 0.0);
    assert_eq!(js_number(" 10 "), 10.0);
    assert_eq!(js_number("0x10"), 16.0);
    assert_eq!(js_number("1e2"), 100.0);
    assert!(js_number("abc").is_nan());
    assert!(js_number("10.5").fract() != 0.0);
    // The ECMAScript whitespace set is what trims: BOM/NBSP yes, U+0085 no.
    assert_eq!(js_number("\u{FEFF}7\u{00A0}"), 7.0);
    assert!(js_number("\u{0085}7").is_nan());
  }

  #[test]
  fn is_integer_accepts_only_finite_whole_numbers() {
    assert!(is_integer(0.0));
    assert!(is_integer(-3.0));
    assert!(is_integer(1e21));
    assert!(!is_integer(1.5));
    assert!(!is_integer(f64::NAN));
    assert!(!is_integer(f64::INFINITY));
    assert!(!is_integer(f64::NEG_INFINITY));
  }
}
