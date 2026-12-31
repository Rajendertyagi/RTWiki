use super::*;

/// Parses a `:index` path parameter as a plain decimal non-negative
/// integer. Only an all-digits string is a valid address; a digit
/// string beyond the safe-integer range is still a valid integer
/// format, so it is addressed as out of range
/// ([`MAX_SAFE_INTEGER`]) rather than as malformed. Returns `None` for
/// anything else (hex, exponent, whitespace, signed forms).
pub fn parse_diagram_index(raw: &str) -> Option<usize> {
  if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  let mut value: usize = 0;
  for b in raw.bytes() {
    let digit = (b - b'0') as usize;
    value = value
      .checked_mul(10)
      .and_then(|v| v.checked_add(digit))
      .unwrap_or(usize::MAX);
    if value > MAX_SAFE_INTEGER {
      return Some(MAX_SAFE_INTEGER);
    }
  }
  Some(value)
}

/// Rewrites one diagram source in stored page content. Pure content
/// surgery: nothing is rendered or executed, and persistence (CAS,
/// revision capture, search reindex) stays with the normal page-update
/// service path in the caller. Rich pages are walked with the same
/// traversal and caps as extraction; diagram pages go through the
/// versioned schema (v2). Malformed
/// stored content is [`PageError::DiagramMalformed`], distinctly from
/// an out-of-range index ([`PageError::DiagramNotFound`]), so the route
/// can answer 422 vs 404.
pub fn update_diagram_source(
  page_type: &PageType,
  content: &str,
  index: usize,
  source: &str,
  language: Option<VisualPageDiagramLanguage>,
) -> PageResult<String> {
  match page_type {
    PageType::Diagram => {
      let parsed = parse_visual_page_content(content).map_err(PageError::DiagramMalformed)?;
      if index >= parsed.blocks.len() {
        return Err(PageError::DiagramNotFound);
      }
      let target = &parsed.blocks[index];
      let target_language = language.unwrap_or(target.language);
      if target.source == source && target.language == target_language {
        return Ok(content.to_string());
      }
      let mut updated = parsed.blocks.clone();
      updated[index].source = source.to_string();
      updated[index].language = target_language;
      let serialized = serialize_visual_page_blocks(&updated);
      // Revalidate exactly as Bun does before returning the new content.
      parse_visual_page_content(&serialized).map_err(PageError::DiagramMalformed)?;
      Ok(serialized)
    }
    PageType::Rich => {
      if content.is_empty() {
        return Err(PageError::DiagramNotFound);
      }
      let Some(mut data) = parse_stored_json(content) else {
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not valid JSON.".to_string(),
        ));
      };
      if !data.is_array() {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not a block array.".to_string(),
        ));
      }
      if let Err(error) = validate_rich_document(&data) {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(error));
      }
      let mut found = false;
      let mut unchanged = false;
      {
        let blocks = data.as_array_mut().expect("array checked above");
        walk_diagram_blocks(blocks, &mut |block, diagram_index| {
          if diagram_index != index {
            return true;
          }
          let Some(obj) = block.as_object_mut() else {
            return true;
          };
          let current_source = obj
            .get("content")
            .map(|c| plain_content_to_string(c, 0))
            .unwrap_or_default();
          let current_language = normalize_language(
            obj
              .get("props")
              .and_then(Value::as_object)
              .and_then(|p| p.get("language")),
          );
          let language_unchanged = language.is_none_or(|req| req == current_language);
          if current_source == source && language_unchanged {
            found = true;
            unchanged = true;
            return false;
          }
          // A bare-string content stays a string; a `PlainContent[]`
          // becomes a single text node. Every other prop is preserved.
          let content_is_array = obj.get("content").map(Value::is_array).unwrap_or(false);
          if content_is_array {
            let mut text_node = Map::new();
            text_node.insert("type".to_string(), Value::String("text".to_string()));
            text_node.insert("text".to_string(), Value::String(source.to_string()));
            text_node.insert("styles".to_string(), Value::Object(Map::new()));
            obj.insert(
              "content".to_string(),
              Value::Array(vec![Value::Object(text_node)]),
            );
          } else {
            obj.insert("content".to_string(), Value::String(source.to_string()));
          }
          if let Some(language) = language {
            let language_value = Value::String(language.as_str().to_string());
            match obj.get_mut("props") {
              Some(props) if props.is_object() => {
                props
                  .as_object_mut()
                  .expect("props checked as object")
                  .insert("language".to_string(), language_value);
              }
              _ => {
                let mut props = Map::new();
                props.insert("language".to_string(), language_value);
                obj.insert("props".to_string(), Value::Object(props));
              }
            }
          }
          found = true;
          false
        });
      }
      if !found {
        release_stored_json(data);
        return Err(PageError::DiagramNotFound);
      }
      if unchanged {
        release_stored_json(data);
        return Ok(content.to_string());
      }
      let serialized = serde_json::to_string(&data).unwrap_or_default();
      release_stored_json(data);
      Ok(serialized)
    }
    _ => Err(PageError::DiagramNotFound),
  }
}
