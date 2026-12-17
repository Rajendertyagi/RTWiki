use super::*;

/// App-owned relative URL prefix for internal links. A hash-style
/// relative URL is chosen over a custom scheme because the editor
/// (TipTap-based) strips unknown protocols from link marks.
pub const RTWIKI_LINK_PREFIX: &str = "#/page/";

/// Extracts the target page ID from an internal link href, or `None`.
/// Deliberately loose (any id of 8+ UTF-16 units): stored rich-editor
/// links depend on that tolerance.
pub fn parse_internal_link_href(href: &str) -> Option<String> {
  let id = href.strip_prefix(RTWIKI_LINK_PREFIX)?;
  if utf16_len(id) >= 8 {
    Some(id.to_string())
  } else {
    None
  }
}

/// Builds the internal-link href for a page id.
pub fn build_internal_link_href(page_id: &str) -> String {
  format!("{RTWIKI_LINK_PREFIX}{page_id}")
}

/// Extracts every internal link target from a canonical Rich Note
/// document. Only real link marks are indexed — plain text resembling a
/// link, external URLs, and preservation payloads (plain strings inside
/// code blocks, never link marks) can never produce entries. Total on
/// malformed input: returns an empty vec. Only a top-level JSON array
/// is accepted (unlike rich search extraction, which also accepts the
/// `{blocks}` object form) — preserved exactly from Bun.
///
/// The walk is an explicit-stack DFS in Bun's pre-order (node, then its
/// `content` subtree, then its `children` subtree), deduplicated in
/// first-seen order like Bun's `Set`. Table cells are *not* walked:
/// Bun's `collectLinks` follows only `content`/`children` arrays, and a
/// table's `content` is an object, so links inside cells are not
/// indexed. Preserved, not "fixed".
pub fn extract_page_links(stored_content: &str) -> Vec<String> {
  let Some(data) = parse_stored_json(stored_content) else {
    return Vec::new();
  };
  let Some(blocks) = data.as_array() else {
    release_stored_json(data);
    return Vec::new();
  };
  let mut out: Vec<String> = Vec::new();
  let mut seen: HashSet<String> = HashSet::new();
  let mut stack: Vec<&Value> = blocks.iter().rev().collect();
  while let Some(node) = stack.pop() {
    let Some(obj) = node.as_object() else {
      continue;
    };
    if obj.get("type").and_then(Value::as_str) == Some("link") {
      if let Some(href) = obj.get("href").and_then(Value::as_str) {
        if let Some(id) = parse_internal_link_href(href) {
          if seen.insert(id.clone()) {
            out.push(id);
          }
        }
      }
    }
    // Children pushed first so the content subtree pops (and completes)
    // before the children subtree, matching Bun's recursion order.
    if let Some(children) = obj.get("children").and_then(Value::as_array) {
      for child in children.iter().rev() {
        stack.push(child);
      }
    }
    if let Some(content) = obj.get("content").and_then(Value::as_array) {
      for item in content.iter().rev() {
        stack.push(item);
      }
    }
  }
  release_stored_json(data);
  out
}

/// Finds the first occurrence of a link to `target_id` and returns a
/// short readable snippet of surrounding inline text (the link's own
/// words plus neighbouring text, buffer capped at the last 120 UTF-16
/// units per Bun's `.slice(-120)`). Returns `None` when the document
/// does not link the target. Ported from `findLinkContext`, including
/// its per-array buffer reset and JS trim.
///
/// Deviation (pathological depth only): Bun recurses without a cap, so
/// a document nested tens of thousands of link levels deep overflows
/// its stack; the Rust walk stops descending past depth 512 and simply
/// reports no context. Real documents nest a handful of levels.
pub fn find_link_context(stored_content: &str, target_id: &str) -> Option<String> {
  const MAX_DEPTH: usize = 512;
  let data = parse_stored_json(stored_content)?;
  let Some(blocks) = data.as_array() else {
    release_stored_json(data);
    return None;
  };
  let mut result: Option<String> = None;

  fn visit(
    items: &[Value],
    target_id: &str,
    result: &mut Option<String>,
    depth: usize,
  ) {
    if result.is_some() || depth > MAX_DEPTH {
      return;
    }
    let mut buffer = String::new();
    for raw in items {
      if result.is_some() {
        return;
      }
      let Some(node) = raw.as_object() else {
        continue;
      };
      if node.get("type").and_then(Value::as_str) == Some("link") {
        if let Some(href) = node.get("href").and_then(Value::as_str) {
          if parse_internal_link_href(href).as_deref() == Some(target_id) {
            let mut linked_text = String::new();
            if let Some(content) = node.get("content").and_then(Value::as_array) {
              for inner in content {
                if let Some(text) = inner
                  .as_object()
                  .and_then(|o| o.get("text"))
                  .and_then(Value::as_str)
                {
                  linked_text.push_str(text);
                }
              }
            }
            *result = Some(js_trim(&format!("{buffer}{linked_text}")).to_string());
            return;
          }
        }
      }
      if let Some(text) = node.get("text").and_then(Value::as_str) {
        buffer = format!("{buffer}{text} ");
        buffer = last_utf16_units(&buffer, 120);
      }
      if let Some(content) = node.get("content").and_then(Value::as_array) {
        visit(content, target_id, result, depth + 1);
        if result.is_some() {
          return;
        }
      }
    }
  }

  fn walk_blocks(
    blocks: &[Value],
    target_id: &str,
    result: &mut Option<String>,
    depth: usize,
  ) {
    if result.is_some() || depth > MAX_DEPTH {
      return;
    }
    for raw in blocks {
      if result.is_some() {
        return;
      }
      let Some(block) = raw.as_object() else {
        continue;
      };
      if let Some(content) = block.get("content").and_then(Value::as_array) {
        visit(content, target_id, result, depth);
        if result.is_some() {
          return;
        }
      }
      if let Some(children) = block.get("children").and_then(Value::as_array) {
        walk_blocks(children, target_id, result, depth + 1);
        if result.is_some() {
          return;
        }
      }
    }
  }

  walk_blocks(blocks, target_id, &mut result, 0);
  release_stored_json(data);
  result.filter(|s| !s.is_empty())
}
