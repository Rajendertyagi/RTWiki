//! AI tool manifest derivation from the OpenAPI spec (`openapi/index.ts`).

use serde_json::{json, Map, Value};

use super::spec::AI_SAFE_TAG;

/// One derived tool (`AiTool`, `openapi/index.ts:162-169`). Every
/// field comes from the operation in the cached spec.
pub fn derive_ai_tools(spec: &Value) -> Vec<Value> {
  let mut tools: Vec<Value> = Vec::new();
  let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
    return tools;
  };
  for (path, path_item) in paths {
    let Some(operations) = path_item.as_object() else {
      continue;
    };
    for (method, operation) in operations {
      if operation.is_null() {
        continue;
      }
      let tagged = operation
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some(AI_SAFE_TAG)));
      if !tagged {
        continue;
      }
      let name = match operation.get("operationId") {
        Some(Value::String(id)) => id.clone(),
        _ => fallback_tool_name(method, path),
      };
      let description = match operation.get("summary") {
        Some(value) if !value.is_null() => value.clone(),
        _ => match operation.get("description") {
          Some(value) if !value.is_null() => value.clone(),
          _ => Value::String(String::new()),
        },
      };
      let parameters = match operation.get("parameters") {
        Some(value) if !value.is_null() => value.clone(),
        _ => json!([]),
      };
      let request_body = match operation.get("requestBody") {
        Some(value) => value.clone(),
        None => Value::Null,
      };
      let mut tool = Map::new();
      tool.insert("name".to_string(), Value::String(name));
      tool.insert("description".to_string(), description);
      tool.insert(
        "method".to_string(),
        Value::String(method.to_uppercase()),
      );
      tool.insert("path".to_string(), Value::String(path.clone()));
      tool.insert("parameters".to_string(), parameters);
      tool.insert("requestBody".to_string(), request_body);
      tools.push(Value::Object(tool));
    }
  }
  tools
}

/// Bun's fallback tool name (`openapi/index.ts:184`):
/// `` `${method.toLowerCase()}${path.replace(/[^A-Za-z0-9]+/g, '_')}` ``
/// — each run of non-alphanumerics collapses to one underscore.
fn fallback_tool_name(method: &str, path: &str) -> String {
  let mut sanitized = String::with_capacity(path.len());
  let mut in_run = false;
  for ch in path.chars() {
    if ch.is_ascii_alphanumeric() {
      sanitized.push(ch);
      in_run = false;
    } else if !in_run {
      sanitized.push('_');
      in_run = true;
    }
  }
  format!("{}{sanitized}", method.to_lowercase())
}

/// The AI-tool group of a path: the first segment after `/api/`
/// (`/^\/api\/([^/]+)/`, `app.ts:370-372`). Paths outside `/api/`
/// (or `/api/` itself) have group `""`, which no enabled group map
/// contains.
pub fn tool_group_for_path(path: &str) -> &str {
  match path.strip_prefix("/api/") {
    Some(rest) => rest.split('/').next().unwrap_or(""),
    None => "",
  }
}
