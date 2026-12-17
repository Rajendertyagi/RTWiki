use super::*;

/// Parsed canonical HTML-page content (`HtmlPageContentV3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlContent {
  pub html: String,
  pub js_enabled: bool,
}

/// Parses and validates HTML-page content against the canonical v3
/// schema. Error strings are Bun's verbatim (JSON failure, Zod first
/// issue, byte-bound refine).
pub fn parse_html_content(raw: &str) -> Result<HtmlContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("HTML page content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(obj, &["version", "html", "jsEnabled"])?;
    expected_literal(obj.get("version"), 3)?;
    let html = expected_string(obj.get("html"))?;
    if html.len() > MAX_HTML_BYTES {
      return Err(format!(
        "html exceeds the maximum of {MAX_HTML_BYTES} UTF-8 bytes"
      ));
    }
    let js_enabled = expected_bool(obj.get("jsEnabled"))?;
    Ok(HtmlContent { html, js_enabled })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// The canonical empty HTML document (`EMPTY_HTML_DOCUMENT`).
pub(super) const EMPTY_HTML_DOCUMENT: &str = "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title></title>\n</head>\n<body>\n\n</body>\n</html>\n";

/// A fresh, empty HTML page: canonical empty document, scripts enabled
/// (own-code trust, ADR-048 — new pages only; stored values are never
/// rewritten).
pub fn create_empty_html_content() -> HtmlContent {
  HtmlContent {
    html: EMPTY_HTML_DOCUMENT.to_string(),
    js_enabled: true,
  }
}

/// Serializes HTML-page content for storage.
pub fn serialize_html_content(content: &HtmlContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(3.into()));
  map.insert("html".to_string(), Value::String(content.html.clone()));
  map.insert(
    "jsEnabled".to_string(),
    Value::Bool(content.js_enabled),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Parsed canonical Code Note content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeContent {
  pub language: String,
  pub source: String,
}

/// Parses and validates Code Note content. Error strings are Bun's
/// verbatim.
pub fn parse_code_content(raw: &str) -> Result<CodeContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Code Note content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(obj, &["version", "language", "source"])?;
    expected_literal(obj.get("version"), 1)?;
    Ok(CodeContent {
      language: expected_string(obj.get("language"))?,
      source: expected_string(obj.get("source"))?,
    })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// A fresh, empty Code Note (`plaintext`, empty source).
pub fn create_empty_code_content() -> CodeContent {
  CodeContent {
    language: "plaintext".to_string(),
    source: String::new(),
  }
}

/// Serializes a Code Note for storage; the source is written verbatim.
pub fn serialize_code_content(content: &CodeContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(1.into()));
  map.insert(
    "language".to_string(),
    Value::String(content.language.clone()),
  );
  map.insert("source".to_string(), Value::String(content.source.clone()));
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Parsed canonical File Note content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
  pub attachment_url: String,
  pub display_name: Option<String>,
  pub detected_format: String,
}

/// Extracts the opaque id from a canonical attachment URL
/// (`^/api/attachments/([A-Za-z0-9_-]{1,64})$`), or `None`.
pub fn attachment_id_from_url(url: &str) -> Option<String> {
  let id = url.strip_prefix("/api/attachments/")?;
  if id.is_empty()
    || id.len() > 64
    || !id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
  {
    return None;
  }
  Some(id.to_string())
}

/// Parses and validates File Note content. Error strings are Bun's
/// verbatim, including the custom URL-pattern message.
pub fn parse_file_content(raw: &str) -> Result<FileContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Document content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(
      obj,
      &["version", "attachmentUrl", "displayName", "detectedFormat"],
    )?;
    expected_literal(obj.get("version"), 1)?;
    let attachment_url = expected_string(obj.get("attachmentUrl"))?;
    if attachment_id_from_url(&attachment_url).is_none() {
      return Err("A Document must reference one canonical attachment URL.".to_string());
    }
    let display_name = match obj.get("displayName") {
      None => None,
      Some(v) => Some(expected_string(Some(v))?),
    };
    let detected_format = expected_string(obj.get("detectedFormat"))?;
    if detected_format.is_empty() {
      return Err("Too small: expected string to have >=1 characters".to_string());
    }
    Ok(FileContent {
      attachment_url,
      display_name,
      detected_format,
    })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// Parsed canonical Render Note content (always the v2 shape; v1
/// documents upgrade `language` to `jsx` in memory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderContent {
  pub source: String,
  pub mode: String,
  pub enabled: bool,
  pub language: String,
}

/// Parses and validates Render Note content. Any schema failure is
/// Bun's union failure message, `Invalid input`; only the JSON failure
/// has its own string.
pub fn parse_render_content(raw: &str) -> Result<RenderContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Render Note content must be canonical JSON.".to_string());
  };
  let result = parse_render_value(&parsed);
  super::models::release_stored_json(parsed);
  result
}

pub(super) fn parse_render_value(parsed: &Value) -> Result<RenderContent, String> {
  let invalid = || "Invalid input".to_string();
  let Some(obj) = parsed.as_object() else {
    return Err(invalid());
  };
  let version = obj.get("version");
  let is_v1 = version.map(|v| crate::features::pages::diagrams::json_number_eq(v, 1)).unwrap_or(false);
  let is_v2 = version.map(|v| crate::features::pages::diagrams::json_number_eq(v, 2)).unwrap_or(false);
  if !is_v1 && !is_v2 {
    return Err(invalid());
  }
  let allowed: &[&str] = if is_v1 {
    &["version", "source", "mode", "enabled"]
  } else {
    &["version", "source", "mode", "enabled", "language"]
  };
  if reject_unknown_keys(obj, allowed).is_err() {
    return Err(invalid());
  }
  let source = expected_string(obj.get("source")).map_err(|_| invalid())?;
  let mode = expected_string(obj.get("mode")).map_err(|_| invalid())?;
  if mode != "component" && mode != "script" {
    return Err(invalid());
  }
  let enabled = expected_bool(obj.get("enabled")).map_err(|_| invalid())?;
  let language = if is_v1 {
    "jsx".to_string()
  } else {
    let language = expected_string(obj.get("language")).map_err(|_| invalid())?;
    if language != "jsx" && language != "tsx" {
      return Err(invalid());
    }
    language
  };
  Ok(RenderContent {
    source,
    mode,
    enabled,
    language,
  })
}

/// A fresh, enabled Render Note with empty source, in JSX mode.
pub fn create_empty_render_content() -> RenderContent {
  RenderContent {
    source: String::new(),
    mode: "component".to_string(),
    enabled: true,
    language: "jsx".to_string(),
  }
}

/// Serializes a Render Note for storage (always the current v2 shape).
pub fn serialize_render_content(content: &RenderContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(2.into()));
  map.insert("source".to_string(), Value::String(content.source.clone()));
  map.insert("mode".to_string(), Value::String(content.mode.clone()));
  map.insert("enabled".to_string(), Value::Bool(content.enabled));
  map.insert(
    "language".to_string(),
    Value::String(content.language.clone()),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// The Markdown starter source (`MARKDOWN_STARTER_SOURCE`).
pub const MARKDOWN_STARTER_SOURCE: &str = "# Topic Title\n\n> A one-line summary of what this note covers.\n\n## Key Points\n\n- First important point\n- Second important point\n- Third important point\n\n## Definitions\n\n| Term      | Meaning        |\n| --------- | -------------- |\n| Concept A | Short meaning |\n| Concept B | Short meaning |\n\n## Code\n\n```ts\nconst example = 'replace with real code';\n```\n\n## Checklist\n\n- [ ] Read the source material\n- [ ] Summarize in your own words\n- [ ] Test your understanding\n\nSee the [project home](https://example.com) for related notes.\n";

/// Serializes Markdown page content for storage.
pub fn serialize_markdown_content(markdown: &str) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(1.into()));
  map.insert(
    "markdown".to_string(),
    Value::String(markdown.to_string()),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Starter content used when a Markdown page is created.
pub fn create_starter_markdown_content() -> String {
  serialize_markdown_content(MARKDOWN_STARTER_SOURCE)
}

/// Parses Markdown page content, returning the source on success. The
/// two failures are reported separately, exactly as Bun: over-length
/// names the limit, a wrong version names the version mismatch, and
/// everything else is the generic invalid-document message. Issue
/// order is field order (version before markdown), as in Zod.
pub fn parse_markdown_page_content(stored: &str) -> Result<String, String> {
  let trimmed = js_trim(stored);
  if trimmed.is_empty() {
    return Err("Stored content is empty.".to_string());
  }
  let Some(parsed) = super::models::parse_stored_json(trimmed) else {
    return Err("Stored content is not valid JSON.".to_string());
  };
  let result = (|| {
    let generic = || "Stored content is not a valid Markdown page document.".to_string();
    let Some(obj) = parsed.as_object() else {
      return Err(generic());
    };
    let version_ok = obj
      .get("version")
      .map(|v| crate::features::pages::diagrams::json_number_eq(v, 1))
      .unwrap_or(false);
    if !version_ok {
      return Err("This note was saved by a different version of RTWiki.".to_string());
    }
    let Some(markdown) = obj.get("markdown").and_then(Value::as_str) else {
      return Err(generic());
    };
    if utf16_len(markdown) > MAX_TEXT_SOURCE_CHARS {
      return Err(format!(
        "This note's Markdown is longer than the {} character limit.",
        "100,000"
      ));
    }
    Ok(markdown.to_string())
  })();
  super::models::release_stored_json(parsed);
  result
}
