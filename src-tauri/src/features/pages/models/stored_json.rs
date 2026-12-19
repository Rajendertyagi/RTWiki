use super::*;

/// Parses stored page JSON for the link/search walks.
///
/// Hand-written iterative parser (explicit frame stack, no call
/// recursion at any depth). serde_json's deserializer is recursive
/// descent — its `unbounded_depth` feature only lifts the depth
/// *check*, so a 100,000-deep stored document (which Bun's
/// `JSON.parse` accepts and the search walk then depth-caps) would
/// overflow the stack inside the parser. This parser accepts exactly
/// the JSON grammar `JSON.parse` accepts for the shapes stored pages
/// contain — objects, arrays, strings with escapes, numbers,
/// true/false/null, JSON whitespace only, trailing content rejected —
/// and returns `None` on malformed input (Bun's
/// total-on-malformed contract). Lone UTF-16 surrogates in `\u`
/// escapes decode to U+FFFD (JS would keep a lone surrogate, which a
/// Rust `String` cannot represent; unreachable in editor-produced
/// content). The walks consuming the tree are depth-capped or
/// iterative, and [`release_stored_json`] dismantles deep trees
/// without recursive drop, so no depth of stored JSON can overflow
/// the stack anywhere in extraction.
pub(crate) fn parse_stored_json(stored: &str) -> Option<Value> {
  parse_json_iterative(stored)
}

/// One in-progress container on the iterative parser's stack.
enum JsonFrame {
  Array(Vec<Value>),
  /// Completed pairs plus the pending key awaiting its value.
  Object(Vec<(String, Value)>, Option<String>),
}

/// Owns the parser's in-progress tree so every exit is drop-safe: an
/// error return, a `?`, or a panic dismantles it iteratively instead of
/// recursing. Plain local `Vec<JsonFrame>`/`Option<Value>` values would
/// recurse through `Value`'s drop on a 100,000-deep malformed document
/// and abort the process; `Drop` here moves every child value onto an
/// explicit worklist first, so each `Value` is empty when dropped.
struct JsonTree {
  stack: Vec<JsonFrame>,
  root: Option<Value>,
}

impl JsonTree {
  fn new() -> Self {
    Self {
      stack: Vec::new(),
      root: None,
    }
  }
}

impl Drop for JsonTree {
  fn drop(&mut self) {
    let mut worklist: Vec<Value> = Vec::new();
    if let Some(root) = self.root.take() {
      worklist.push(root);
    }
    for frame in self.stack.drain(..) {
      match frame {
        JsonFrame::Array(items) => worklist.extend(items),
        JsonFrame::Object(pairs, _) => {
          for (_, value) in pairs {
            worklist.push(value);
          }
        }
      }
    }
    release_values(&mut worklist);
  }
}

fn json_skip_ws(b: &[u8], i: &mut usize) {
  while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
    *i += 1;
  }
}

fn json_parse_hex4(b: &[u8], start: usize) -> Option<u32> {
  if start + 4 > b.len() {
    return None;
  }
  let mut value: u32 = 0;
  for &digit in &b[start..start + 4] {
    let d = (digit as char).to_digit(16)?;
    value = value * 16 + d;
  }
  Some(value)
}

/// Parses a JSON string at `b[*i] == '"'`, advancing past the closing
/// quote. Rejects unescaped control characters and invalid escapes.
fn json_parse_string(s: &str, b: &[u8], i: &mut usize) -> Option<String> {
  *i += 1; // opening quote
  let mut out = String::new();
  let mut seg_start = *i;
  loop {
    if *i >= b.len() {
      return None;
    }
    match b[*i] {
      b'"' => {
        out.push_str(&s[seg_start..*i]);
        *i += 1;
        return Some(out);
      }
      b'\\' => {
        out.push_str(&s[seg_start..*i]);
        *i += 1; // at the escape character
        if *i >= b.len() {
          return None;
        }
        match b[*i] {
          b'"' => {
            out.push('"');
            *i += 1;
          }
          b'\\' => {
            out.push('\\');
            *i += 1;
          }
          b'/' => {
            out.push('/');
            *i += 1;
          }
          b'b' => {
            out.push('\u{0008}');
            *i += 1;
          }
          b'f' => {
            out.push('\u{000C}');
            *i += 1;
          }
          b'n' => {
            out.push('\n');
            *i += 1;
          }
          b'r' => {
            out.push('\r');
            *i += 1;
          }
          b't' => {
            out.push('\t');
            *i += 1;
          }
          b'u' => {
            let hi = json_parse_hex4(b, *i + 1)?;
            *i += 5; // past 'u' and its four hex digits
            if (0xD800..0xDC00).contains(&hi) {
              // High surrogate: combine with a following \uDC00-\uDFFF.
              let low = if *i + 1 < b.len() && b[*i] == b'\\' && b[*i + 1] == b'u' {
                json_parse_hex4(b, *i + 2).filter(|lo| (0xDC00..0xE000).contains(lo))
              } else {
                None
              };
              match low {
                Some(lo) => {
                  let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                  out.push(char::from_u32(cp)?);
                  *i += 6;
                }
                None => out.push('\u{FFFD}'),
              }
            } else if (0xDC00..0xE000).contains(&hi) {
              out.push('\u{FFFD}'); // lone low surrogate
            } else {
              out.push(char::from_u32(hi)?);
            }
          }
          _ => return None,
        }
        seg_start = *i;
      }
      0x00..=0x1F => return None,
      _ => {
        *i += 1;
      }
    }
  }
}

/// Parses a JSON number token at `b[*i]`, strictly per grammar
/// (`-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?`).
fn json_parse_number(b: &[u8], i: &mut usize) -> Option<Value> {
  let start = *i;
  if *i < b.len() && b[*i] == b'-' {
    *i += 1;
  }
  if *i >= b.len() {
    return None;
  }
  match b[*i] {
    b'0' => {
      *i += 1;
    }
    b'1'..=b'9' => {
      while *i < b.len() && b[*i].is_ascii_digit() {
        *i += 1;
      }
    }
    _ => return None,
  }
  if *i < b.len() && b[*i] == b'.' {
    *i += 1;
    if *i >= b.len() || !b[*i].is_ascii_digit() {
      return None;
    }
    while *i < b.len() && b[*i].is_ascii_digit() {
      *i += 1;
    }
  }
  if *i < b.len() && (b[*i] == b'e' || b[*i] == b'E') {
    *i += 1;
    if *i < b.len() && (b[*i] == b'+' || b[*i] == b'-') {
      *i += 1;
    }
    if *i >= b.len() || !b[*i].is_ascii_digit() {
      return None;
    }
    while *i < b.len() && b[*i].is_ascii_digit() {
      *i += 1;
    }
  }
  let token = std::str::from_utf8(&b[start..*i]).ok()?;
  token.parse::<serde_json::Number>().ok().map(Value::Number)
}

/// Attaches a completed value to the innermost open container (or as
/// the root). Object attachment consumes the pending key.
fn json_attach(stack: &mut [JsonFrame], root: &mut Option<Value>, value: Value) -> Option<()> {
  match stack.last_mut() {
    None => {
      *root = Some(value);
      Some(())
    }
    Some(JsonFrame::Array(items)) => {
      items.push(value);
      Some(())
    }
    Some(JsonFrame::Object(pairs, pending)) => {
      let key = pending.take()?;
      pairs.push((key, value));
      Some(())
    }
  }
}

fn parse_json_iterative(s: &str) -> Option<Value> {
  let b = s.as_bytes();
  let mut i = 0usize;
  let mut tree = JsonTree::new();

  loop {
    json_skip_ws(b, &mut i);
    if tree.root.is_some() {
      break;
    }

    // Object key context: innermost object awaits a key.
    if matches!(tree.stack.last(), Some(JsonFrame::Object(_, None))) {
      if i >= b.len() || b[i] != b'"' {
        return None;
      }
      let key = json_parse_string(s, b, &mut i)?;
      json_skip_ws(b, &mut i);
      if i >= b.len() || b[i] != b':' {
        return None;
      }
      i += 1;
      if let Some(JsonFrame::Object(_, pending)) = tree.stack.last_mut() {
        *pending = Some(key);
      }
      continue;
    }

    // Value context: root, array element, or object value after ':'.
    if i >= b.len() {
      return None;
    }
    let completed: Value = match b[i] {
      b'[' => {
        i += 1;
        json_skip_ws(b, &mut i);
        if i < b.len() && b[i] == b']' {
          i += 1;
          Value::Array(Vec::new())
        } else {
          tree.stack.push(JsonFrame::Array(Vec::new()));
          continue;
        }
      }
      b'{' => {
        i += 1;
        json_skip_ws(b, &mut i);
        if i < b.len() && b[i] == b'}' {
          i += 1;
          Value::Object(serde_json::Map::new())
        } else {
          tree.stack.push(JsonFrame::Object(Vec::new(), None));
          continue;
        }
      }
      b'"' => Value::String(json_parse_string(s, b, &mut i)?),
      b't' => {
        if !b[i..].starts_with(b"true") {
          return None;
        }
        i += 4;
        Value::Bool(true)
      }
      b'f' => {
        if !b[i..].starts_with(b"false") {
          return None;
        }
        i += 5;
        Value::Bool(false)
      }
      b'n' => {
        if !b[i..].starts_with(b"null") {
          return None;
        }
        i += 4;
        Value::Null
      }
      b'-' | b'0'..=b'9' => json_parse_number(b, &mut i)?,
      _ => return None,
    };
    json_attach(&mut tree.stack, &mut tree.root, completed)?;
    if tree.root.is_some() {
      break;
    }

    // After a completed element: comma (next element/key) or the
    // container's closer. A closer completes the container into its
    // parent, which is itself a completed element — so closers loop
    // here until a comma or the root ends the phase.
    'phase2: loop {
      if tree.root.is_some() {
        break 'phase2;
      }
      json_skip_ws(b, &mut i);
      if i >= b.len() {
        return None;
      }
      match tree.stack.last() {
        Some(JsonFrame::Array(_)) => {
          if b[i] == b',' {
            i += 1;
            break 'phase2;
          }
          if b[i] == b']' {
            i += 1;
            if let Some(JsonFrame::Array(items)) = tree.stack.pop() {
              json_attach(&mut tree.stack, &mut tree.root, Value::Array(items))?;
              continue 'phase2;
            }
            return None;
          }
          return None;
        }
        Some(JsonFrame::Object(_, pending)) => {
          if pending.is_some() {
            return None;
          }
          if b[i] == b',' {
            i += 1;
            break 'phase2;
          }
          if b[i] == b'}' {
            i += 1;
            if let Some(JsonFrame::Object(pairs, _)) = tree.stack.pop() {
              let object: serde_json::Map<String, Value> = pairs.into_iter().collect();
              json_attach(&mut tree.stack, &mut tree.root, Value::Object(object))?;
              continue 'phase2;
            }
            return None;
          }
          return None;
        }
        None => return None,
      }
    }
  }

  json_skip_ws(b, &mut i);
  if i != b.len() {
    return None;
  }
  tree.root.take()
}

/// Releases a parsed stored-JSON tree without recursive drop: children
/// are moved onto an explicit stack level by level, so each `Value` is
/// dropped only once emptied. A plain recursive `drop` of a
/// 100,000-deep tree would overflow the stack; this cannot.
pub(crate) fn release_stored_json(value: Value) {
  release_values(&mut vec![value]);
}

/// Dismantles every queued value without recursive drop: a value's
/// children are moved onto the worklist before it is dropped, so each
/// `Value` is empty by the time its own drop runs.
fn release_values(worklist: &mut Vec<Value>) {
  while let Some(current) = worklist.pop() {
    match current {
      Value::Array(items) => {
        for item in items {
          worklist.push(item);
        }
      }
      Value::Object(map) => {
        for (_, val) in map {
          worklist.push(val);
        }
      }
      _ => {}
    }
  }
}

/// Edge cases of the stored-JSON reader. Test-only: the parser above is not
/// changed by this module.
#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn parse(input: &str) -> Option<Value> {
    parse_stored_json(input)
  }

  #[test]
  fn numbers_keep_their_json_shapes() {
    // Negative zero parses as a number equal to zero.
    let negative_zero = parse("-0").expect("-0 parses");
    assert!(matches!(negative_zero, Value::Number(_)));
    assert_eq!(negative_zero.as_f64(), Some(0.0));

    // Integers beyond 2^53 stay exact (serde_json stores u64/i64 exactly
    // unless arbitrary_precision is enabled, which this crate does not use).
    let big = parse("9007199254740993").expect("big integer parses");
    assert_eq!(big, json!(9007199254740993u64));
    assert_eq!(big.to_string(), "9007199254740993");

    // Ordinary and extreme-but-finite exponents.
    assert_eq!(parse("1e2"), Some(json!(100.0)));
    assert_eq!(parse("2.5E-3"), Some(json!(0.0025)));
    assert!(parse("1e308").is_some(), "a finite extreme exponent parses");
    // Out-of-range exponents are refused, not silently turned into inf.
    assert_eq!(parse("1e999"), None);

    // Grammar refusals.
    assert_eq!(parse("01"), None);
    assert_eq!(parse("1."), None);
    assert_eq!(parse("-"), None);
  }

  #[test]
  fn unicode_escapes_and_surrogates() {
    assert_eq!(parse(r#""\uD83D\uDE00""#), Some(json!("😀")));
    assert_eq!(parse(r#""\u00e9""#), Some(json!("é")));
    // Unpaired surrogates become the replacement character, never a crash.
    assert_eq!(parse(r#""\uD800""#), Some(json!("\u{FFFD}")));
    assert_eq!(parse(r#""\uDC00""#), Some(json!("\u{FFFD}")));
    assert_eq!(parse(r#""\uD800x""#), Some(json!("\u{FFFD}x")));
    // Truncated escapes are refused.
    assert_eq!(parse(r#""\u12""#), None);
  }

  #[test]
  fn deep_nesting_beyond_serde_json_default_limit() {
    // serde_json's recursive parser stops at its 128-level recursion limit;
    // this reader is iterative, so a much deeper document still parses and
    // releases.
    let depth = 1_000;
    let deep = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    assert!(serde_json::from_str::<Value>(&deep).is_err());
    let parsed = parse(&deep).expect("the iterative reader handles it");
    assert_eq!(parsed.to_string(), deep, "the whole nest survives");
    release_stored_json(parsed);
  }

  #[test]
  fn object_key_order_survives_a_round_trip() {
    // preserve_order keeps insertion order, which the editor's block JSON
    // relies on.
    let input = r#"{"zeta":1,"alpha":2,"middle":{"b":1,"a":2}}"#;
    let parsed = parse(input).expect("parses");
    assert_eq!(parsed.to_string(), input);
    let keys: Vec<&String> = parsed.as_object().expect("object").keys().collect();
    assert_eq!(keys, ["zeta", "alpha", "middle"]);
  }
}
