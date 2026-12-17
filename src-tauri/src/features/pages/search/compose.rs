use super::*;

/// A page's whole searchable representation: its own text, then the
/// text of every document it references, in reference order. The
/// page's own text is placed first and therefore always survives;
/// attachment text fills the remaining budget deterministically, so
/// re-indexing an unchanged page produces a byte-identical row.
/// Empty sources are skipped; truncation is by UTF-16 units.
pub fn compose_searchable_content(page_text: &str, attachment_texts: &[String]) -> String {
  let mut parts: Vec<String> = Vec::new();
  let mut length = 0usize;
  for source in std::iter::once(page_text).chain(attachment_texts.iter().map(String::as_str)) {
    if source.is_empty() {
      continue;
    }
    let separator = if parts.is_empty() {
      0
    } else {
      SOURCE_SEPARATOR.encode_utf16().count()
    };
    let source_len = utf16_len(source);
    if length + separator + source_len > SEARCH_INDEX_MAX_CHARS {
      let remaining = SEARCH_INDEX_MAX_CHARS - length - separator;
      if remaining > 0 {
        parts.push(slice_utf16_units(source, remaining));
      }
      break;
    }
    parts.push(source.to_string());
    length += separator + source_len;
  }
  parts.join(SOURCE_SEPARATOR)
}
