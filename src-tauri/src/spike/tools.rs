use serde::Deserialize;
use serde_json::{json, Value};

/// The AI-tool group of a path, mirroring Bun `src/server/app.ts`: the first
/// segment after `/api/` (`/api/pages/{id}` → `pages`). Paths outside `/api/`
/// have no group (`""`, which no enabled group map contains).
pub fn tool_group_for_path(path: &str) -> &str {
  match path.strip_prefix("/api/") {
    Some(rest) => rest.split('/').next().unwrap_or(""),
    None => "",
  }
}

/// Bun `deriveAiTools` name fallback (`src/server/openapi/index.ts`):
/// `` `${method.toLowerCase()}${path.replace(/[^A-Za-z0-9]+/g, '_')}` `` —
/// each run of non-alphanumerics collapses to one underscore.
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

/// Derive the AI tool list from a generated OpenAPI document: every operation
/// tagged `ai-safe`, projected to the exact Bun tool shape
/// (`src/server/openapi/index.ts` `deriveAiTools`): `name` (operationId, or
/// the Bun fallback), `description` (summary, else description, else `""`),
/// `method`, `path`, `parameters` (else `[]`), `requestBody` (else `null`).
/// This mirrors the production policy (no second hand-authored tool list).
/// Sorted by path then method for a stable manifest — Bun iterates spec
/// insertion order instead; see the parity report.
pub fn tools_from_spec(spec: &Value) -> Vec<Value> {
  tools_from_spec_for_group(spec, None)
}

/// `tools_from_spec` with Bun group filtering (`src/server/app.ts`):
/// `None` is "enabled with every group on" (all `ai-safe` tools);
/// `Some(group)` keeps only tools whose group (first segment after `/api/`)
/// equals `group` — the spike analogue of a settings map with one group on.
pub fn tools_from_spec_for_group(spec: &Value, group: Option<&str>) -> Vec<Value> {
  let mut tools: Vec<Value> = Vec::new();
  let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
    return tools;
  };
  for (path, item) in paths {
    if let Some(wanted) = group {
      if tool_group_for_path(path) != wanted {
        continue;
      }
    }
    let Some(operations) = item.as_object() else {
      continue;
    };
    for (method, operation) in operations {
      let tagged = operation
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some("ai-safe")));
      if tagged {
        let name = operation
          .get("operationId")
          .and_then(Value::as_str)
          .filter(|id| !id.is_empty())
          .map(str::to_string)
          .unwrap_or_else(|| fallback_tool_name(method, path));
        let description = operation
          .get("summary")
          .and_then(Value::as_str)
          .or_else(|| operation.get("description").and_then(Value::as_str))
          .unwrap_or("")
          .to_string();
        tools.push(json!({
          "name": name,
          "description": description,
          "method": method.to_uppercase(),
          "path": path,
          "parameters": operation.get("parameters").cloned().unwrap_or_else(|| json!([])),
          "requestBody": operation.get("requestBody").cloned().unwrap_or(Value::Null),
        }));
      }
    }
  }
  tools.sort_by(|a, b| {
    let path_cmp = a
      .get("path")
      .and_then(Value::as_str)
      .cmp(&b.get("path").and_then(Value::as_str));
    path_cmp.then_with(|| {
      a.get("method")
        .and_then(Value::as_str)
        .cmp(&b.get("method").and_then(Value::as_str))
    })
  });
  tools
}

/// Spike-only analogue of the Bun AI-tools settings envelope: the distinct
/// groups present in the spec, each `true` when included by the current
/// filter. Bun reads these booleans from the settings DB
/// (`src/server/app.ts`); the spike derives them from its query parameters.
pub(super) fn spike_tool_groups(spec: &Value, group: Option<&str>, enabled: bool) -> Value {
  let mut groups = serde_json::Map::new();
  for tool in tools_from_spec(spec) {
    if let Some(path) = tool.get("path").and_then(Value::as_str) {
      let name = tool_group_for_path(path).to_string();
      let included = enabled && group.is_none_or(|wanted| wanted == name);
      groups.insert(name, json!(included));
    }
  }
  Value::Object(groups)
}

#[derive(Deserialize)]
pub(super) struct AiToolsQuery {
  pub(super) group: Option<String>,
  pub(super) enabled: Option<bool>,
}
