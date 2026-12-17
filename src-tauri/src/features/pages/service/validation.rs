use super::*;

/// Zod's `received` type name for a JSON value (or `undefined` when the
/// key is absent), for the `Invalid input: expected X, received Y`
/// messages Bun's parsers surface verbatim.
pub(super) fn zod_received(value: Option<&Value>) -> &'static str {
  match value {
    None => "undefined",
    Some(Value::Null) => "null",
    Some(Value::Bool(_)) => "boolean",
    Some(Value::Number(_)) => "number",
    Some(Value::String(_)) => "string",
    Some(Value::Array(_)) => "array",
    Some(Value::Object(_)) => "object",
  }
}

pub(super) fn expected_string(value: Option<&Value>) -> Result<String, String> {
  match value.and_then(Value::as_str) {
    Some(s) => Ok(s.to_string()),
    None => Err(format!(
      "Invalid input: expected string, received {}",
      zod_received(value)
    )),
  }
}

pub(super) fn expected_bool(value: Option<&Value>) -> Result<bool, String> {
  match value.and_then(Value::as_bool) {
    Some(b) => Ok(b),
    None => Err(format!(
      "Invalid input: expected boolean, received {}",
      zod_received(value)
    )),
  }
}

/// `z.strictObject` unknown-key rejection: the first unrecognized key
/// in document order, with Zod's exact message.
pub(super) fn reject_unknown_keys(
  obj: &serde_json::Map<String, Value>,
  allowed: &[&str],
) -> Result<(), String> {
  for key in obj.keys() {
    if !allowed.contains(&key.as_str()) {
      return Err(format!("Unrecognized key: \"{key}\""));
    }
  }
  Ok(())
}

pub(super) fn expected_object(value: &Value) -> Result<&serde_json::Map<String, Value>, String> {
  value.as_object().ok_or_else(|| {
    format!(
      "Invalid input: expected object, received {}",
      zod_received(Some(value))
    )
  })
}

pub(super) fn expected_literal(value: Option<&Value>, literal: i64) -> Result<(), String> {
  match value {
    Some(v) if crate::features::pages::diagrams::json_number_eq(v, literal) => Ok(()),
    _ => Err(format!("Invalid input: expected {literal}")),
  }
}

/// Resolves the stored content string for a newly created page.
/// Lenient creation: an omitted/empty content string becomes the
/// canonical starter document for html/diagram/markdown/code/render;
/// rich and file store `''` verbatim ("not uploaded yet" / editor
/// supplies the document on load). Any other value must already be
/// canonical and is stored verbatim, never re-serialized.
pub(super) fn resolve_created_content(page_type: &PageType, content: &str) -> PageResult<String> {
  match page_type {
    PageType::Html => {
      if content.is_empty() {
        return Ok(serialize_html_content(&create_empty_html_content()));
      }
      parse_html_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Diagram => {
      if content.is_empty() {
        return Ok(create_starter_visual_content());
      }
      parse_visual_page_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Markdown => {
      if content.is_empty() {
        return Ok(create_starter_markdown_content());
      }
      parse_markdown_page_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Rich => {
      if content.is_empty() {
        return Ok(content.to_string());
      }
      parse_rich_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::File => {
      if content.is_empty() {
        return Ok(content.to_string());
      }
      parse_file_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Code => {
      if content.is_empty() {
        return Ok(serialize_code_content(&create_empty_code_content()));
      }
      parse_code_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Render => {
      if content.is_empty() {
        return Ok(serialize_render_content(&create_empty_render_content()));
      }
      parse_render_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
  }
}

/// Validates replacement content against the page's own (immutable)
/// type. Empty content is **not** special-cased here: on update it
/// means "the caller sent nothing useful", and quietly replacing a
/// note with a template because a write arrived empty is data loss.
pub(super) fn validate_replacement_content(page_type: &PageType, content: &str) -> PageResult<()> {
  match page_type {
    PageType::Html => parse_html_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Diagram => parse_visual_page_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Markdown => parse_markdown_page_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Rich => {
      if content.is_empty() {
        return Err(page_validation("Rich Note content cannot be empty."));
      }
      parse_rich_content(content).map_err(page_validation)
    }
    PageType::File => parse_file_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Code => parse_code_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Render => parse_render_content(content)
      .map_err(page_validation)
      .map(|_| ()),
  }
}

/// True when the page type owns a dedicated Mermaid workspace
/// (`VISUAL_PAGE_TYPES` — Diagram only).
pub fn is_visual_page_type(page_type: &PageType) -> bool {
  *page_type == PageType::Diagram
}

// ---------------------------------------------------------------------------
// Create (single, batch, template resolution)
// ---------------------------------------------------------------------------
