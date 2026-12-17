//! Query-string helpers for the schedule routes (Hono `c.req.query`
//! semantics).

/// Percent-decoding with Hono `c.req.query` semantics, as in the
/// pages/attachments routes: `+` decodes to space, valid `%XX`
/// escapes decode, and malformed escapes (a `%` not followed by two
/// hex digits) stay literal. Hono's `tryDecodeURIComponent` falls
/// back to the raw string per undecodable `%XX` run on invalid
/// UTF-8; this byte-wise form instead lossy-decodes invalid UTF-8
/// to U+FFFD. For the `confirm` gate only the exact strings
/// `confirm`/`permanent` matter, so a malformed sequence can never
/// spuriously match under either fallback.
fn percent_decode(input: &str) -> String {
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

/// The first `confirm` query value (`c.req.query('confirm')`): both
/// key and value are percent-decoded, so `con%66irm=permanent`
/// matches, as Hono's does.
pub(super) fn query_confirm(query: Option<&str>) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == "confirm" {
      return Some(percent_decode(value));
    }
  }
  None
}
