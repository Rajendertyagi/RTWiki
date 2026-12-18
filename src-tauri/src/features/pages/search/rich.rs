use super::*;

fn beyond_depth_cap(depth: usize) -> bool {
  depth > SEARCH_MAX_BLOCK_DEPTH
}

/// Recursively collects readable text from an inline-content array.
/// Plain strings contribute themselves; objects contribute their
/// `text` (if a string) and recurse into array `content` (link marks).
fn collect_inline(items: &Value, out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  let Some(items) = items.as_array() else {
    return;
  };
  for item in items {
    match item {
      Value::String(s) => out.push(s.clone()),
      Value::Object(obj) => {
        if let Some(text) = obj.get("text").and_then(Value::as_str) {
          out.push(text.to_string());
        }
        if let Some(content) = obj.get("content") {
          if content.is_array() {
            collect_inline(content, out, depth + 1);
          }
        }
      }
      _ => {}
    }
  }
}

/// Prop names that are authored prose and therefore belong in the
/// index (`PROSE_PROP_NAMES`): only `caption`. Every other prop is a
/// URL or a style value and stays out.
const PROSE_PROP_NAMES: [&str; 1] = ["caption"];

/// Emits the readable text a block carries in its own `content`,
/// applying the per-type policy for ONE level. The preservation marker
/// is checked first and returns outright (before any caption is read):
/// a codeBlock holding the marker is `containUnknownBlocks()` output
/// and none of its payload is prose. Formula/diagram/mind-map source
/// and unknown types contribute nothing beyond a caption prop.
fn collect_own_block_text(block: &Value, out: &mut Vec<String>, depth: usize) {
  let Some(obj) = block.as_object() else {
    return;
  };
  let Some(block_type) = obj.get("type").and_then(Value::as_str) else {
    return;
  };
  let content = obj.get("content");

  if let Some(Value::String(s)) = content {
    if s.starts_with(UNSUPPORTED_BLOCK_MARKER) {
      return;
    }
  }
  // Array content is walked exactly once: the chunks are kept (an
  // all-empty array still contributes exactly what it did before) and
  // their single join is reused by the preservation-marker check and by
  // the prose/codeBlock arms below, instead of re-collecting the same
  // array for each.
  let array_content: Option<(Vec<String>, String)> = match content {
    Some(c @ Value::Array(_)) => {
      let mut inline: Vec<String> = Vec::new();
      collect_inline(c, &mut inline, depth);
      let joined = inline.join(" ");
      Some((inline, joined))
    }
    _ => None,
  };
  if let Some((_, joined)) = &array_content {
    if joined.starts_with(UNSUPPORTED_BLOCK_MARKER) {
      return;
    }
  }

  if let Some(props) = obj.get("props").and_then(Value::as_object) {
    for name in PROSE_PROP_NAMES {
      if let Some(value) = props.get(name).and_then(Value::as_str) {
        if !value.is_empty() {
          out.push(value.to_string());
        }
      }
    }
  }

  match block_type {
    "paragraph" | "heading" | "quote" | "bulletListItem" | "numberedListItem" | "checkListItem"
    | "callout" => {
      if let Some((inline, joined)) = &array_content {
        // Same chunks the marker check saw: push their single join.
        if !inline.is_empty() {
          out.push(joined.clone());
        }
      } else if let Some(c) = content {
        collect_inline(c, out, depth);
      }
    }
    "codeBlock" => {
      // Both the stored PlainContent array form (collected above) and
      // the bare-string partial form are read, so a real stored code
      // block is findable.
      let text = match &array_content {
        Some((_, joined)) => joined.clone(),
        None => content
          .and_then(Value::as_str)
          .unwrap_or_default()
          .to_string(),
      };
      if text.starts_with(UNSUPPORTED_BLOCK_MARKER) {
        return;
      }
      if !text.is_empty() {
        out.push(text);
      }
    }
    "table" => {
      // A table keeps its text in `content.rows[].cells[]`, not in
      // `children`. All three stored cell shapes are read: plain
      // string, bare inline array, and `{type:'tableCell', content}`.
      let Some(rows) = content
        .and_then(Value::as_object)
        .and_then(|o| o.get("rows"))
        .and_then(Value::as_array)
      else {
        return;
      };
      for row in rows {
        let Some(cells) = row
          .as_object()
          .and_then(|o| o.get("cells"))
          .and_then(Value::as_array)
        else {
          continue;
        };
        for cell in cells {
          match cell {
            Value::String(s) => out.push(s.clone()),
            Value::Array(_) => collect_inline(cell, out, depth + 1),
            Value::Object(cell_obj) => {
              if let Some(c) = cell_obj.get("content") {
                if c.is_array() {
                  collect_inline(c, out, depth + 1);
                }
              }
            }
            _ => {}
          }
        }
      }
    }
    // mathBlock / diagram / retired mindMap / any unknown type: skip source.
    _ => {}
  }
}

/// Descends into a block's child blocks (sub-lists and any nesting).
fn collect_child_blocks(children: Option<&Value>, out: &mut Vec<String>, depth: usize) {
  let Some(children) = children.and_then(Value::as_array) else {
    return;
  };
  for child in children {
    if child.is_object() {
      collect_block_text(child, out, depth);
    }
  }
}

/// Emits readable text for one block AND everything nested inside it,
/// mirroring the dashboard preview's traversal: own text first, then
/// `children` at depth+1. The per-type policy stays in
/// [`collect_own_block_text`] so it applies identically at every depth.
fn collect_block_text(block: &Value, out: &mut Vec<String>, depth: usize) {
  if beyond_depth_cap(depth) {
    return;
  }
  collect_own_block_text(block, out, depth);
  let children = block.as_object().and_then(|o| o.get("children"));
  collect_child_blocks(children, out, depth + 1);
}

/// Parses a canonical BlockNote document (array of blocks, or an object
/// whose `blocks` array holds them) and returns readable text only.
/// Total on malformed input: returns `''` so a corrupt page never
/// crashes indexing. JSON punctuation, internal props and the
/// preservation marker are never indexed.
pub fn extract_searchable_rich(stored_content: &str) -> String {
  let Some(data) = parse_stored_json(stored_content) else {
    return String::new();
  };
  let blocks: Option<&Vec<Value>> = if let Some(arr) = data.as_array() {
    Some(arr)
  } else if let Some(blocks) = data
    .as_object()
    .and_then(|o| o.get("blocks"))
    .and_then(Value::as_array)
  {
    Some(blocks)
  } else {
    None
  };
  let Some(blocks) = blocks else {
    release_stored_json(data);
    return String::new();
  };
  let mut chunks: Vec<String> = Vec::new();
  for block in blocks {
    if block.is_object() {
      collect_block_text(block, &mut chunks, 0);
    }
  }
  release_stored_json(data);
  slice_utf16_units(
    &collapse_js_whitespace(&chunks.join(" ")),
    SEARCH_EXTRACTION_MAX_CHARS,
  )
}

/// Resolves the text written into `search_index.content` for a page
/// write, per page type. Legacy/malformed content indexes as empty
/// rather than leaking JSON into search results; the title remains
/// searchable either way.
pub fn extract_searchable_content(page_type: &PageType, stored_content: &str) -> String {
  match page_type {
    // Dedicated Diagram pages: the Mermaid source is deliberately NOT
    // indexed — only the page title remains searchable.
    PageType::Diagram => String::new(),
    PageType::Html => {
      let Some(parsed) = parse_stored_json(stored_content) else {
        return String::new();
      };
      let html = parsed
        .as_object()
        .filter(|obj| {
          obj
            .get("version")
            .map(|v| v.as_i64() == Some(3) || v.as_f64() == Some(3.0))
            .unwrap_or(false)
        })
        .and_then(|obj| obj.get("html"))
        .and_then(Value::as_str)
        .map(str::to_string);
      release_stored_json(parsed);
      match html {
        Some(html) => extract_searchable_html(&html),
        None => String::new(),
      }
    }
    PageType::Markdown => {
      let Some(parsed) = parse_stored_json(stored_content) else {
        return String::new();
      };
      let markdown = parsed
        .as_object()
        .and_then(|obj| obj.get("markdown"))
        .and_then(Value::as_str)
        .map(str::to_string);
      release_stored_json(parsed);
      match markdown {
        // Comments stripped first, so the cap counts visible text only.
        Some(md) => slice_utf16_units(
          &strip_markdown_inline_comments(&md),
          SEARCH_EXTRACTION_MAX_CHARS,
        ),
        None => String::new(),
      }
    }
    // Code Notes: the authored source is readable text; `language` is
    // metadata and deliberately not indexed as prose.
    PageType::Code => slice_utf16_units(
      &read_string_field(stored_content, "source"),
      SEARCH_EXTRACTION_MAX_CHARS,
    ),
    // File Notes: display name and detected format describe the
    // referenced attachment; the opaque URL is not indexed.
    PageType::File => {
      let parts: Vec<String> = [
        read_string_field(stored_content, "displayName"),
        read_string_field(stored_content, "detectedFormat"),
      ]
      .into_iter()
      .filter(|part| !part.is_empty())
      .collect();
      slice_utf16_units(&parts.join(" "), SEARCH_EXTRACTION_MAX_CHARS)
    }
    // Render Notes: the authored JSX source is readable text, indexed
    // as plain text, never executed.
    PageType::Render => slice_utf16_units(
      &read_string_field(stored_content, "source"),
      SEARCH_EXTRACTION_MAX_CHARS,
    ),
    // Rich pages: parse BlockNote JSON into readable text (never raw JSON).
    PageType::Rich => extract_searchable_rich(stored_content),
  }
}
