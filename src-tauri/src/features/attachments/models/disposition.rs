//! Content-Disposition (port of `content-disposition.ts`).

use crate::features::pages::models::js_trim;

/// The policy a **downloaded** document is served under
/// (`DOCUMENT_CONTENT_SECURITY_POLICY`, `content-disposition.ts:13`).
pub const DOCUMENT_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";

/// The policy a document served **inline** is served under
/// (`DOCUMENT_VIEW_CONTENT_SECURITY_POLICY`, `content-disposition.ts:55`).
/// Deliberately a separate name for the same measured value, exactly as
/// Bun keeps them separate.
pub const DOCUMENT_VIEW_CONTENT_SECURITY_POLICY: &str = DOCUMENT_CONTENT_SECURITY_POLICY;

/// How much of a name to keep before it stops being a filename.
const MAX_DISPLAY_NAME_CHARS: usize = 120;

/// Builds the `Content-Disposition` value for offering a document for
/// download or inline view: the plain `filename=` for old clients and
/// the RFC 5987 `filename*=` form current browsers prefer.
pub fn content_disposition(
  kind: &str,
  original_name: Option<&str>,
  fallback_extension: &str,
) -> String {
  let safe_ascii = ascii_fallback_name(original_name, fallback_extension);
  let encoded = encode_rfc5987(original_name, fallback_extension);
  format!("{kind}; filename=\"{safe_ascii}\"; filename*=UTF-8''{encoded}")
}

/// A plain-ASCII name for clients that do not read `filename*`: anything
/// outside a conservative set becomes `_`, runs collapse, leading marks
/// are stripped, and a usable extension is guaranteed.
fn ascii_fallback_name(original_name: Option<&str>, fallback_extension: &str) -> String {
  let base = base_name(original_name);
  let mut without_marks = String::with_capacity(base.len());
  for ch in base.chars() {
    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ' ' | '-') {
      without_marks.push(ch);
    } else {
      without_marks.push('_');
    }
  }
  let mut collapsed = String::with_capacity(without_marks.len());
  let mut previous_underscore = false;
  for ch in without_marks.chars() {
    if ch == '_' {
      if previous_underscore {
        continue;
      }
      previous_underscore = true;
    } else {
      previous_underscore = false;
    }
    collapsed.push(ch);
  }
  let stripped = collapsed.trim_start_matches([' ', '.', '_', '-']);
  let bounded: String = stripped.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
  let with_extension = if has_usable_extension(&bounded) {
    bounded
  } else if bounded.is_empty() {
    format!("document.{fallback_extension}")
  } else {
    format!("{bounded}.{fallback_extension}")
  };
  if !with_extension.is_empty() && with_extension.chars().all(|c| c == '.') {
    format!("document.{fallback_extension}")
  } else {
    with_extension
  }
}

/// `/\.[A-Za-z0-9]{1,8}$/` — a trailing dot followed by 1–8 alphanumerics.
fn has_usable_extension(name: &str) -> bool {
  let Some(dot) = name.rfind('.') else {
    return false;
  };
  let ext = &name[dot + 1..];
  !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The percent-encoded UTF-8 form, built from the base name with
/// anything that could terminate a header encoded away.
fn encode_rfc5987(original_name: Option<&str>, fallback_extension: &str) -> String {
  let base = base_name(original_name);
  let source = if base.is_empty() {
    format!("document.{fallback_extension}")
  } else {
    base
  };
  // JS `source.slice(0, 200)` counts UTF-16 units; a split surrogate
  // decodes lossily (only reachable at the cap boundary).
  let units: Vec<u16> = source.encode_utf16().take(200).collect();
  let sliced = String::from_utf16_lossy(&units);
  let mut out = String::with_capacity(sliced.len());
  for byte in sliced.as_bytes() {
    let ch = *byte as char;
    if matches!(ch, '"' | '\r' | '\n' | ';' | '\\') || *byte < 0x21 || *byte > 0x7e {
      out.push_str(&format!("%{:02X}", byte));
    } else {
      out.push(ch);
    }
  }
  out
}

/// The name with no directory part, control characters removed and
/// JS-trimmed (`baseName`).
fn base_name(original_name: Option<&str>) -> String {
  let Some(original_name) = original_name else {
    return String::new();
  };
  let last_separator = original_name
    .rfind(|c| c == '/' || c == '\\')
    .map(|index| index + 1)
    .unwrap_or(0);
  let trimmed = &original_name[last_separator..];
  let cleaned: String = trimmed
    .chars()
    .filter(|ch| {
      let code = *ch as u32;
      code > 0x1f && code != 0x7f
    })
    .collect();
  js_trim(&cleaned).to_string()
}
