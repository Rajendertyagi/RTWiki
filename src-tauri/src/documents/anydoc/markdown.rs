//! Markdown post-processing for anydoc output: link/image destination
//! sanitisation (Bun parity) and plain-text flattening.

use std::fmt::Write as _;

use anydoc::model::{Block, CellSlot};

use crate::documents::trait_api::SearchTextFlattener;

/// Whether `scheme` has the shape of a URI scheme (`[a-z][a-z0-9+.-]*`).
fn is_uri_scheme(scheme: &str) -> bool {
  let mut chars = scheme.chars();
  match chars.next() {
    Some(first) if first.is_ascii_alphabetic() => {}
    _ => return false,
  }
  chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Sanitize one Markdown link/image destination exactly as Bun's Markdown
/// generator does (`officeparser` `sanitizeMarkdownUrl`): control
/// characters are stripped before the scheme check, `//host` is read as
/// `https://host`, only http/https/mailto/tel survive (plus `data:image/*`
/// for images), and a surviving target is percent-encoded for the
/// characters that could break out of `](...)`.
fn sanitize_markdown_target(target: &str, allow_data_image: bool) -> String {
  let trimmed = target.trim();
  let stripped: String = trimmed.chars().filter(|c| !c.is_ascii_control()).collect();
  let normalized = if let Some(rest) = stripped.strip_prefix("//") {
    if rest.starts_with('/') {
      return String::new();
    }
    format!("https:{stripped}")
  } else {
    stripped
  };
  if let Some(colon) = normalized.find(':') {
    let scheme = &normalized[..colon];
    if is_uri_scheme(scheme) {
      let lower = scheme.to_ascii_lowercase();
      let allowed = matches!(lower.as_str(), "http" | "https" | "mailto" | "tel")
        || (allow_data_image
          && lower == "data"
          && normalized[colon + 1..]
            .to_ascii_lowercase()
            .starts_with("image/"));
      if !allowed {
        return String::new();
      }
    }
  }
  let mut encoded = String::with_capacity(normalized.len());
  let mut utf8 = [0u8; 4];
  for c in normalized.chars() {
    if c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '"' | '`' | '\\') {
      // Percent-encode every UTF-8 byte: `c as u32` would emit a code
      // point, not an octet, and is invalid for non-ASCII characters.
      for &byte in c.encode_utf8(&mut utf8).as_bytes() {
        write!(&mut encoded, "%{byte:02X}").expect("writing to a String cannot fail");
      }
    } else {
      encoded.push(c);
    }
  }
  // `&` before an entity-looking sequence becomes `&amp;` (the JS
  // lookahead `&(?=#\d+;|#[xX][0-9a-fA-F]+;|[A-Za-z][A-Za-z0-9]*;)`).
  let mut out = String::with_capacity(encoded.len());
  let mut copied = 0usize;
  for (index, _) in encoded.match_indices('&') {
    out.push_str(&encoded[copied..index]);
    out.push_str(if starts_with_entity(&encoded[index + 1..]) {
      "&amp;"
    } else {
      "&"
    });
    copied = index + 1;
  }
  out.push_str(&encoded[copied..]);
  out
}

/// The JS lookahead `&(?=#\d+;|#[xX][0-9a-fA-F]+;|[A-Za-z][A-Za-z0-9]*;)`
/// applied to the text after `&`: the candidate is everything up to the
/// FIRST `;`, so a later `;` can never make a non-entity look like one.
fn starts_with_entity(rest: &str) -> bool {
  let Some((body, _)) = rest.split_once(';') else {
    return false;
  };
  match body.strip_prefix('#') {
    Some(number) => {
      if let Some(hex) = number
        .strip_prefix('x')
        .or_else(|| number.strip_prefix('X'))
      {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
      } else {
        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
      }
    }
    None => {
      let mut bytes = body.bytes();
      matches!(bytes.next(), Some(first) if first.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric())
    }
  }
}

/// Rewrite every inline Markdown link/image destination through
/// [`sanitize_markdown_target`]. anydoc's renderer writes document-supplied
/// URLs verbatim; Bun's Markdown generator neutralizes hostile schemes.
pub(super) fn sanitize_markdown_links(markdown: &str) -> String {
  let bytes = markdown.as_bytes();
  let mut out = String::with_capacity(markdown.len());
  // Destination spans already written into `out`, so the backwards label scan
  // never mistakes a bracket inside an earlier URL for a label opener.
  let mut destinations: Vec<(usize, usize)> = Vec::new();
  let mut i = 0usize;
  while i < bytes.len() {
    if bytes[i] == b']' && bytes.get(i + 1) == Some(&b'(') {
      let is_image = closes_image_label(&out, &destinations);
      out.push_str("](");
      let mut j = i + 2;
      while matches!(bytes.get(j), Some(b' ' | b'\t')) {
        j += 1;
      }
      if bytes.get(j) == Some(&b'<') {
        let start = j + 1;
        match bytes[start..].iter().position(|b| *b == b'>') {
          Some(offset) => {
            let end = start + offset;
            let span_start = out.len();
            out.push_str(&sanitize_markdown_target(&markdown[start..end], is_image));
            destinations.push((span_start, out.len()));
            i = end + 1;
            continue;
          }
          None => {
            // Unterminated angle destination: fall through treating the
            // rest of the line as an ordinary destination.
          }
        }
      }
      let start = j;
      let mut depth = 0usize;
      while j < bytes.len() {
        match bytes[j] {
          b'\\' => {
            j += 2;
            continue;
          }
          b'(' => depth += 1,
          b')' if depth == 0 => break,
          b')' => depth -= 1,
          _ => {}
        }
        j += 1;
      }
      let end = j.min(bytes.len());
      let span_start = out.len();
      out.push_str(&sanitize_markdown_target(&markdown[start..end], is_image));
      destinations.push((span_start, out.len()));
      i = end;
      continue;
    }
    let ch = markdown[i..].chars().next().expect("in bounds");
    out.push(ch);
    i += ch.len_utf8();
  }
  out
}

/// Whether the `]` just seen closes an image label `![...]` rather than a
/// plain link label `[...]`. Brackets inside earlier link destinations are
/// skipped: they are URL bytes, not label structure.
fn closes_image_label(out: &str, destinations: &[(usize, usize)]) -> bool {
  let bytes = out.as_bytes();
  let mut depth = 0usize;
  let mut index = bytes.len();
  // Destinations are appended in increasing `start` order and never overlap,
  // so one cursor walking backwards with `index` replaces the per-step
  // reverse search (was quadratic in the number of destinations).
  let mut next_destination = destinations.len();
  while index > 0 {
    while next_destination > 0 && destinations[next_destination - 1].0 >= index {
      next_destination -= 1;
    }
    if next_destination > 0 {
      let (start, end) = destinations[next_destination - 1];
      if index <= end {
        index = start;
        continue;
      }
    }
    index -= 1;
    match bytes[index] {
      b']' => depth += 1,
      b'[' => {
        if depth == 0 {
          return index > 0 && bytes[index - 1] == b'!';
        }
        depth -= 1;
      }
      _ => {}
    }
  }
  false
}

/// Walks blocks into the incremental search-text flattener. Returns `false`
/// once the cap is reached, so the caller stops walking.
pub(super) fn plain_text_blocks(blocks: &[Block], out: &mut SearchTextFlattener) -> bool {
  for block in blocks {
    let keep_going = match block {
      Block::Heading { content, .. } | Block::Paragraph(content) => {
        out.push_str(&anydoc::model::inlines_to_plain_text(content)) && out.push_str("\n")
      }
      Block::List(list) => {
        let mut keep_going = true;
        for item in &list.items {
          keep_going = plain_text_blocks(&item.blocks, out);
          if !keep_going {
            break;
          }
        }
        keep_going
      }
      Block::Table(table) => {
        let mut keep_going = true;
        for row in &table.grid {
          for slot in row {
            if let CellSlot::Origin(cell) = slot {
              keep_going = plain_text_blocks(&cell.blocks, out);
              if !keep_going {
                break;
              }
            }
          }
          if !keep_going {
            break;
          }
          keep_going = out.push_str("\n");
          if !keep_going {
            break;
          }
        }
        keep_going
      }
      Block::BlockQuote(blocks) => plain_text_blocks(blocks, out),
      Block::CodeBlock { text, .. } => out.push_str(text) && out.push_str("\n"),
      Block::Math(source) => out.push_str(source) && out.push_str("\n"),
      Block::Rule => out.push_str("\n"),
    };
    if !keep_going {
      return false;
    }
  }
  true
}

#[cfg(test)]
mod tests {
  use super::sanitize_markdown_target;

  #[test]
  fn non_ascii_whitespace_is_percent_encoded_per_utf8_byte() {
    // U+00A0 NO-BREAK SPACE: C2 A0.
    assert_eq!(sanitize_markdown_target("a\u{A0}b", false), "a%C2%A0b");
    // U+2003 EM SPACE: E2 80 83.
    assert_eq!(sanitize_markdown_target("a\u{2003}b", false), "a%E2%80%83b");
    // U+3000 IDEOGRAPHIC SPACE: E3 80 80 (a three-byte character).
    assert_eq!(sanitize_markdown_target("a\u{3000}b", false), "a%E3%80%80b");
  }

  #[test]
  fn entity_lookahead_stops_at_the_first_semicolon() {
    // The old scan swallowed up to the last `;`, saw `amp;b=2` and left
    // the `&` alone; the JS regex matches `&amp;` and escapes it.
    assert_eq!(
      sanitize_markdown_target("?a=1&amp;b=2;c=3", false),
      "?a=1&amp;amp;b=2;c=3"
    );
  }

  #[test]
  fn entity_lookahead_matches_the_js_regex_alternatives() {
    // `#[xX][0-9a-fA-F]+;` needs at least one hex digit after x/X.
    for not_entity in ["&#x;", "&#X;", "&#;", "&#xG;", "&;", "&amp"] {
      assert_eq!(
        sanitize_markdown_target(not_entity, false),
        not_entity,
        "{not_entity}"
      );
    }
    // `#\d+;` and `#[xX][0-9a-fA-F]+;` are entities.
    assert_eq!(sanitize_markdown_target("&#160;", false), "&amp;#160;");
    assert_eq!(sanitize_markdown_target("&#xA0;", false), "&amp;#xA0;");
    // `[A-Za-z][A-Za-z0-9]*;` is an entity.
    assert_eq!(sanitize_markdown_target("&amp;", false), "&amp;amp;");
    assert_eq!(sanitize_markdown_target("&a1;", false), "&amp;a1;");
  }
}
