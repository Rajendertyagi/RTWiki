use super::*;

/// Bound on rich block nesting (`MAX_RICH_BLOCK_DEPTH`): a top-level
/// block is depth 1; nothing deeper is visited or accepted.
pub const MAX_RICH_BLOCK_DEPTH: usize = 64;

/// First `max_units` UTF-16 code units of `s` (JS `.slice(0, n)`). A
/// split surrogate pair decodes lossily to U+FFFD; JS would keep a lone
/// surrogate, which a Rust `String` cannot represent. Only reachable
/// when a cap boundary falls inside an astral character.
pub(super) fn first_utf16_units(s: &str, max_units: usize) -> String {
  if utf16_len(s) <= max_units {
    return s.to_string();
  }
  let units: Vec<u16> = s.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

fn depth_fail() -> String {
  format!("Rich Note content is nested too deeply (maximum {MAX_RICH_BLOCK_DEPTH} levels).")
}

fn validate_inline_content(
  value: &Value,
  depth: usize,
  path: &str,
) -> Result<(), String> {
  if depth > MAX_RICH_BLOCK_DEPTH {
    return Err(depth_fail());
  }
  let Some(obj) = value.as_object() else {
    return Err(format!("{path} must be an inline content object."));
  };
  match obj.get("type").and_then(Value::as_str) {
    Some(t) if !t.is_empty() => {}
    _ => return Err(format!("{path} has a missing or invalid inline content type.")),
  }
  if let Some(text) = obj.get("text") {
    if !text.is_string() {
      return Err(format!("{path} has a non-string text value."));
    }
  }
  if let Some(styles) = obj.get("styles") {
    if !styles.is_object() {
      return Err(format!("{path} has invalid styles (expected an object)."));
    }
  }
  if let Some(props) = obj.get("props") {
    if !props.is_object() {
      return Err(format!("{path} has invalid props (expected an object)."));
    }
  }
  if let Some(href) = obj.get("href") {
    if !href.is_string() {
      return Err(format!("{path} has a non-string href."));
    }
  }
  if let Some(content) = obj.get("content") {
    if content.is_string() {
      // Plain inline content (e.g. a math inline's LaTeX source).
    } else if let Some(items) = content.as_array() {
      for (index, item) in items.iter().enumerate() {
        validate_inline_content(item, depth + 1, &format!("{path}.content[{index}]"))?;
      }
    } else if !content.is_null() {
      return Err(format!(
        "{path} has invalid inline content (expected a string or an array)."
      ));
    }
  }
  Ok(())
}

fn validate_table_content(
  value: &Map<String, Value>,
  depth: usize,
  path: &str,
) -> Result<(), String> {
  let Some(rows) = value.get("rows").and_then(Value::as_array) else {
    return Err(format!(
      "{path} has invalid table content (expected a rows array)."
    ));
  };
  for (row_index, row) in rows.iter().enumerate() {
    let Some(row_obj) = row.as_object() else {
      return Err(format!("{path}.rows[{row_index}] must be an object."));
    };
    let Some(cells) = row_obj.get("cells").and_then(Value::as_array) else {
      return Err(format!(
        "{path}.rows[{row_index}] has invalid cells (expected an array)."
      ));
    };
    for (cell_index, cell) in cells.iter().enumerate() {
      // A cell is either a bare inline-content array or a `tableCell`
      // wrapper; a bare string cell is accepted as-is.
      let items: Option<&Value> = if cell.is_array() {
        Some(cell)
      } else if let Some(cell_obj) = cell.as_object() {
        cell_obj.get("content")
      } else {
        None
      };
      match items {
        Some(v) if v.is_string() => continue,
        Some(v) => {
          let Some(inline_items) = v.as_array() else {
            return Err(format!(
              "{path}.rows[{row_index}].cells[{cell_index}] has invalid content (expected an array)."
            ));
          };
          for (item_index, item) in inline_items.iter().enumerate() {
            validate_inline_content(
              item,
              depth + 1,
              &format!(
                "{path}.rows[{row_index}].cells[{cell_index}].content[{item_index}]"
              ),
            )?;
          }
        }
        None => {
          return Err(format!(
            "{path}.rows[{row_index}].cells[{cell_index}] has invalid content (expected an array)."
          ));
        }
      }
    }
  }
  Ok(())
}

fn validate_block(value: &Value, depth: usize, path: &str) -> Result<(), String> {
  if depth > MAX_RICH_BLOCK_DEPTH {
    return Err(depth_fail());
  }
  let Some(obj) = value.as_object() else {
    return Err(format!("{path} must be a block object."));
  };
  match obj.get("type").and_then(Value::as_str) {
    Some(t) if !t.is_empty() => {}
    _ => return Err(format!("{path} has a missing or invalid block type.")),
  }
  if let Some(id) = obj.get("id") {
    if !id.is_string() {
      return Err(format!("{path} has a non-string id."));
    }
  }
  if let Some(props) = obj.get("props") {
    if !props.is_object() {
      return Err(format!("{path} has invalid props (expected an object)."));
    }
  }
  // Nesting site 1: nested blocks.
  if let Some(children) = obj.get("children") {
    if !children.is_null() {
      let Some(items) = children.as_array() else {
        return Err(format!(
          "{path} has invalid children (expected an array)."
        ));
      };
      for (index, child) in items.iter().enumerate() {
        validate_block(child, depth + 1, &format!("{path}.children[{index}]"))?;
      }
    }
  }
  if let Some(content) = obj.get("content") {
    if content.is_string() {
      // Plain content sugar and preserved unknown blocks are opaque.
    } else if let Some(items) = content.as_array() {
      for (index, item) in items.iter().enumerate() {
        validate_inline_content(item, depth + 1, &format!("{path}.content[{index}]"))?;
      }
    } else if let Some(content_obj) = content.as_object() {
      if content_obj.get("type").and_then(Value::as_str) != Some("tableContent") {
        return Err(format!(
          "{path} has invalid content (expected an array, a string, or table content)."
        ));
      }
      validate_table_content(content_obj, depth + 1, &format!("{path}.content"))?;
    } else if !content.is_null() {
      return Err(format!(
        "{path} has invalid content (expected an array, a string, or table content)."
      ));
    }
  }
  Ok(())
}

/// Validates an already-parsed value as a canonical Rich Note document.
/// Structural only: unknown block and inline types are accepted (the
/// client's `containUnknownBlocks()` output must survive every autosave
/// round-trip). Bun also detects cyclic references; a parsed JSON tree
/// cannot contain cycles, so that check has no Rust counterpart. Error
/// strings are Bun's verbatim, paths included.
pub fn validate_rich_document(value: &Value) -> Result<(), String> {
  let Some(blocks) = value.as_array() else {
    return Err("Rich Note content must be an array of blocks.".to_string());
  };
  for (index, block) in blocks.iter().enumerate() {
    validate_block(block, 1, &format!("block[{index}]"))?;
  }
  Ok(())
}

/// Parses and validates a stored or submitted Rich Note content string.
pub fn parse_rich_content(raw: &str) -> Result<(), String> {
  let Some(parsed) = parse_stored_json(raw) else {
    return Err("Rich Note content must be valid JSON.".to_string());
  };
  let result = validate_rich_document(&parsed);
  release_stored_json(parsed);
  result
}

// ---------------------------------------------------------------------------
// Diagram extraction (`diagram-extraction.ts`)
// ---------------------------------------------------------------------------
