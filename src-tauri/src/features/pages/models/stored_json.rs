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
fn json_attach(
  stack: &mut Vec<JsonFrame>,
  root: &mut Option<Value>,
  value: Value,
) -> Option<()> {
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
  let mut stack: Vec<JsonFrame> = Vec::new();
  let mut root: Option<Value> = None;

  loop {
    json_skip_ws(b, &mut i);
    if root.is_some() {
      break;
    }

    // Object key context: innermost object awaits a key.
    if matches!(stack.last(), Some(JsonFrame::Object(_, None))) {
      if i >= b.len() || b[i] != b'"' {
        return None;
      }
      let key = json_parse_string(s, b, &mut i)?;
      json_skip_ws(b, &mut i);
      if i >= b.len() || b[i] != b':' {
        return None;
      }
      i += 1;
      if let Some(JsonFrame::Object(_, pending)) = stack.last_mut() {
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
          stack.push(JsonFrame::Array(Vec::new()));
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
          stack.push(JsonFrame::Object(Vec::new(), None));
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
    json_attach(&mut stack, &mut root, completed)?;
    if root.is_some() {
      break;
    }

    // After a completed element: comma (next element/key) or the
    // container's closer. A closer completes the container into its
    // parent, which is itself a completed element — so closers loop
    // here until a comma or the root ends the phase.
    'phase2: loop {
      if root.is_some() {
        break 'phase2;
      }
      json_skip_ws(b, &mut i);
      if i >= b.len() {
        return None;
      }
      match stack.last() {
        Some(JsonFrame::Array(_)) => {
          if b[i] == b',' {
            i += 1;
            break 'phase2;
          }
          if b[i] == b']' {
            i += 1;
            if let Some(JsonFrame::Array(items)) = stack.pop() {
              json_attach(&mut stack, &mut root, Value::Array(items))?;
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
            if let Some(JsonFrame::Object(pairs, _)) = stack.pop() {
              let object: serde_json::Map<String, Value> = pairs.into_iter().collect();
              json_attach(&mut stack, &mut root, Value::Object(object))?;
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
  root
}

/// Releases a parsed stored-JSON tree without recursive drop: children
/// are moved onto an explicit stack level by level, so each `Value` is
/// dropped only once emptied. A plain recursive `drop` of a
/// 100,000-deep tree would overflow the stack; this cannot.
pub(crate) fn release_stored_json(value: Value) {
  let mut stack = vec![value];
  while let Some(current) = stack.pop() {
    match current {
      Value::Array(items) => {
        for item in items {
          stack.push(item);
        }
      }
      Value::Object(map) => {
        for (_, val) in map {
          stack.push(val);
        }
      }
      _ => {}
    }
  }
}
