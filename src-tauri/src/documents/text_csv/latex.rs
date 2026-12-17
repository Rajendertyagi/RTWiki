//! Minimal LaTeX-to-text extraction for the TEX handler.

use std::iter::Peekable;
use std::str::CharIndices;

/// The `\begin{document} … \end{document}` body when present (the
/// preamble — class, packages, macro definitions — is not document
/// text), otherwise the whole source.
pub(super) fn document_body(src: &str) -> &str {
  const BEGIN: &str = "\\begin{document}";
  const END: &str = "\\end{document}";
  match src.find(BEGIN) {
    Some(start) => {
      let after = &src[start + BEGIN.len()..];
      match after.find(END) {
        Some(end) => &after[..end],
        None => after,
      }
    }
    None => src,
  }
}

/// Commands whose braced argument is not body text.
const TEX_DROP_ARG_COMMANDS: &[&str] = &["begin", "end", "documentclass", "usepackage"];

/// Maximum nesting depth for recursive group processing. Deeper groups
/// are emitted unprocessed rather than recursing without bound on
/// hostile input (the worker deadline is the backstop).
const TEX_MAX_DEPTH: usize = 32;

pub(super) fn latex_to_text(src: &str) -> String {
  latex_process(src, 0)
}

/// Walks the source by `char_indices` (no whole-input `Vec<char>`); every
/// operation only needs the next chars, never random access.
fn latex_process(src: &str, depth: usize) -> String {
  let mut out = String::with_capacity(src.len());
  let mut chars = src.char_indices().peekable();
  while let Some((_, ch)) = chars.next() {
    match ch {
      '%' => {
        while let Some((_, next)) = chars.peek() {
          if *next == '\n' {
            break;
          }
          chars.next();
        }
      }
      '\\' => {
        let Some((_, next)) = chars.next() else {
          break;
        };
        if next.is_ascii_alphabetic() {
          let mut command = String::new();
          command.push(next);
          while let Some((_, c)) = chars.peek() {
            if c.is_ascii_alphabetic() || *c == '@' {
              command.push(*c);
              chars.next();
            } else {
              break;
            }
          }
          if let Some((_, '*')) = chars.peek() {
            chars.next();
          }
          // A control word gobbles the following space run in LaTeX.
          while let Some((_, c)) = chars.peek() {
            if *c == ' ' || *c == '\t' {
              chars.next();
            } else {
              break;
            }
          }
          match chars.peek() {
            Some((_, '{')) => {
              chars.next();
              let inner = capture_group(&mut chars, '{', '}');
              if TEX_DROP_ARG_COMMANDS.contains(&command.as_str()) {
                out.push('\n');
              } else if depth < TEX_MAX_DEPTH {
                out.push_str(&latex_process(&inner, depth + 1));
              } else {
                out.push_str(&inner);
              }
            }
            Some((_, '[')) => {
              // Optional argument: not body text.
              chars.next();
              let _ = capture_group(&mut chars, '[', ']');
            }
            _ => match command.as_str() {
              "par" | "newline" | "linebreak" | "item" => out.push('\n'),
              _ => {}
            },
          }
        } else if next == '\\' {
          out.push('\n');
        } else {
          out.push(next);
        }
      }
      '$' | '{' | '}' => {}
      '~' => out.push(' '),
      other => out.push(other),
    }
  }
  out
}

/// Capture a balanced group after its opening delimiter was consumed,
/// advancing past the matching close. Returns the inner content (escapes
/// preserved for the recursive pass). Unbalanced input captures to the end
/// of the buffer.
fn capture_group(chars: &mut Peekable<CharIndices<'_>>, open: char, close: char) -> String {
  let mut inner = String::new();
  let mut depth = 1usize;
  while let Some((_, ch)) = chars.next() {
    if ch == '\\' {
      inner.push(ch);
      if let Some((_, escaped)) = chars.next() {
        inner.push(escaped);
      }
      continue;
    }
    if ch == open {
      depth += 1;
      inner.push(ch);
      continue;
    }
    if ch == close {
      depth -= 1;
      if depth == 0 {
        break;
      }
      inner.push(ch);
      continue;
    }
    inner.push(ch);
  }
  inner
}
