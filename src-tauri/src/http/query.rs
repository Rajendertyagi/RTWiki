//! Query-string helpers with Hono's `c.req.query` semantics: the first
//! value for a name wins, `+` decodes to a space, and a malformed percent
//! escape stays literal.
//!
//! Extracted here because the backup routes need the same behaviour the
//! pages and attachments routes already hand-rolled privately; new code
//! uses this one definition. The pages copy has since been folded in here;
//! the attachments and schedule private copies remain known debt to fold in
//! a dedicated change.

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
}
