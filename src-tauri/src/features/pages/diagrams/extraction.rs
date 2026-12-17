use super::*;

/// One diagram source on a page, addressed by traversal `index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramEntry {
  pub index: usize,
  /// Stored block id when the block carries one; absent otherwise.
  pub block_id: Option<String>,
  pub language: VisualPageDiagramLanguage,
  pub source: String,
  /// True when `source` was cut to [`MAX_TEXT_SOURCE_CHARS`].
  pub truncated: bool,
}

/// Block types carrying diagram source. `mindMap` is a read-only alias.
const DIAGRAM_BLOCK_TYPES: [&str; 2] = ["diagram", "mindMap"];

/// Joins inline content to plain text with no separator. Text nodes are
/// taken verbatim and a bare string is already plain content. Depth is
/// capped so hostile stored JSON cannot exhaust the stack through
/// nested inline arrays.
fn plain_content_to_string(content: &Value, depth: usize) -> String {
  if let Some(s) = content.as_str() {
    return s.to_string();
  }
  if depth > MAX_RICH_BLOCK_DEPTH {
    return String::new();
  }
  let Some(items) = content.as_array() else {
    return String::new();
  };
  let mut out = String::new();
  for node in items {
    if let Some(s) = node.as_str() {
      out.push_str(s);
      continue;
    }
    let Some(obj) = node.as_object() else {
      continue;
    };
    if let Some(text) = obj.get("text").and_then(Value::as_str) {
      out.push_str(text);
    }
    if let Some(nested) = obj.get("content") {
      if nested.is_array() {
        out.push_str(&plain_content_to_string(nested, depth + 1));
      }
    }
  }
  out
}

fn to_entry(
  index: usize,
  block_id: Option<String>,
  language: VisualPageDiagramLanguage,
  source: String,
) -> DiagramEntry {
  let truncated = utf16_len(&source) > MAX_TEXT_SOURCE_CHARS;
  DiagramEntry {
    index,
    block_id,
    language,
    source: if truncated {
      first_utf16_units(&source, MAX_TEXT_SOURCE_CHARS)
    } else {
      source
    },
    truncated,
  }
}

/// The one depth-first traversal shared by extraction and update. A
/// top-level block is depth 1; nothing deeper than
/// [`MAX_RICH_BLOCK_DEPTH`] is visited, and the walk stops once
/// [`MAX_VISUAL_PAGE_BLOCKS`] diagram blocks have been visited, so an
/// index the read list exposes is the only index the update path can
/// address. `visit` is called in traversal order with each diagram
/// block and its index; returning `false` stops the walk immediately
/// (the update path uses this once its target is rewritten, so that
/// block's children are not visited). Table cells are not walked.
pub(super) fn walk_diagram_blocks(
  blocks: &mut [Value],
  visit: &mut dyn FnMut(&mut Value, usize) -> bool,
) {
  let mut count = 0usize;
  let mut stopped = false;
  fn walk(
    current: &mut [Value],
    depth: usize,
    count: &mut usize,
    stopped: &mut bool,
    visit: &mut dyn FnMut(&mut Value, usize) -> bool,
  ) {
    if *stopped || depth > MAX_RICH_BLOCK_DEPTH {
      return;
    }
    for block in current.iter_mut() {
      if *stopped || *count >= MAX_VISUAL_PAGE_BLOCKS {
        *stopped = true;
        return;
      }
      let Some(obj) = block.as_object_mut() else {
        continue;
      };
      let is_diagram = obj
        .get("type")
        .and_then(Value::as_str)
        .map(|t| DIAGRAM_BLOCK_TYPES.contains(&t))
        .unwrap_or(false);
      if is_diagram {
        let index = *count;
        *count += 1;
        if !visit(block, index) {
          *stopped = true;
          return;
        }
        if *count >= MAX_VISUAL_PAGE_BLOCKS {
          *stopped = true;
          return;
        }
      }
      // Re-borrow after the visit: `visit` may have mutated this block.
      let children_is_array = block
        .as_object()
        .and_then(|o| o.get("children"))
        .map(Value::is_array)
        .unwrap_or(false);
      if children_is_array {
        let children = block
          .as_object_mut()
          .and_then(|o| o.get_mut("children"))
          .and_then(Value::as_array_mut)
          .expect("children checked as array above");
        walk(children, depth + 1, count, stopped, visit);
      }
      if *stopped {
        return;
      }
    }
  }
  walk(blocks, 1, &mut count, &mut stopped, visit);
}

/// Extracts diagram sources from stored page content.
///
/// Rich pages are parsed as the canonical BlockNote JSON array only —
/// not the `{ blocks }` tolerance search extraction applies — and an
/// empty rich page (`content === ''`) reads as no diagrams. Non-empty
/// malformed rich content and malformed diagram-page content are
/// [`PageError::DiagramMalformed`] (the route answers 422) rather than
/// an empty list, so corruption is visible instead of silent. Every
/// other page type carries no diagrams.
pub fn extract_diagrams(page_type: &PageType, content: &str) -> PageResult<Vec<DiagramEntry>> {
  match page_type {
    PageType::Diagram => {
      let parsed = parse_visual_page_content(content).map_err(PageError::DiagramMalformed)?;
      Ok(
        parsed
          .blocks
          .iter()
          .take(MAX_VISUAL_PAGE_BLOCKS)
          .enumerate()
          .map(|(index, block)| {
            to_entry(
              index,
              Some(block.id.clone()),
              block.language,
              block.source.clone(),
            )
          })
          .collect(),
      )
    }
    PageType::Rich => {
      if content.is_empty() {
        return Ok(Vec::new());
      }
      let Some(mut data) = parse_stored_json(content) else {
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not valid JSON.".to_string(),
        ));
      };
      let Some(blocks) = data.as_array_mut() else {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not a block array.".to_string(),
        ));
      };
      let mut diagrams: Vec<DiagramEntry> = Vec::new();
      walk_diagram_blocks(blocks, &mut |block, index| {
        let block_id = block
          .as_object()
          .and_then(|o| o.get("id"))
          .and_then(Value::as_str)
          .map(str::to_string);
        let language = normalize_language(
          block
            .as_object()
            .and_then(|o| o.get("props"))
            .and_then(|p| p.as_object())
            .and_then(|o| o.get("language")),
        );
        let source = block
          .as_object()
          .and_then(|o| o.get("content"))
          .map(|c| plain_content_to_string(c, 0))
          .unwrap_or_default();
        diagrams.push(to_entry(index, block_id, language, source));
        true
      });
      release_stored_json(data);
      Ok(diagrams)
    }
    _ => Ok(Vec::new()),
  }
}
