//! Page HTTP routes (Phase 4 Rounds B–C) — port of
//! `src/server/routes/pages.ts` and `src/server/routes/recovery.ts`.
//!
//! HTTP/extractors only: every handler reads the body through the
//! shared Round A reader (`MAX_PAGE_JSON_BODY_BYTES`, 415/413/400
//! semantics), validates it at the route layer with Bun's Zod
//! first-issue messages (probed against the installed Zod build —
//! field-declaration order, unknown keys stripped, `version`'s
//! custom message for every invalid form), then calls the service.
//! No SQL and no Axum types below this layer; service errors map
//! through the one `page_error_response` in `http/mod.rs`, with the
//! single per-route exception Bun itself makes (the trash-restore
//! route does not catch `RecoveryDataExpiredError`, so a corrupt
//! snapshot answers the generic 500 there — `pages.ts:827-829`).
//!
//! OpenAPI: the sixteen `ai-safe` operations Bun documents are
//! annotated with the exact capture `operationId`s, summaries,
//! descriptions, parameters and inline request-body schemas
//! (Phase 0 capture, committed fixture slices under
//! `tests/fixtures/`). The seven undocumented operations Bun
//! mounts without `describeRoute` (trash list, backlinks, links,
//! revision list/restore, permanent delete, recovery operations)
//! are mounted without utoipa annotations, exactly as Bun omits
//! them from `/openapi.json` — so no untagged route can enter the
//! derived AI manifest.
//!
//! `GET /api/pages/{id}/attachments` is owned by the attachments
//! slice (Phase 5 Round B): its handler lives in
//! `features/attachments/routes.rs` and is registered in
//! `pages_router` below, under Bun's mount.

use super::diagrams::{
  extract_diagrams, parse_diagram_index, update_diagram_source, DiagramEntry,
  VisualPageDiagramLanguage,
};
use super::models::{
  is_js_whitespace, is_schema_uuid, utf16_len, BatchMovePageInput, ConvertPageInput,
  CreatePageInput, ListPagesOptions, NoteColor, NoteIcon, PageError, PageType, UpdatePageInput,
  MAX_BATCH_DELETE_PAGES, MAX_BATCH_MOVE_PAGES, MAX_BATCH_PAGES, MAX_BATCH_RESTORE_PAGES,
  MAX_PAGE_TITLE_LENGTH, MAX_TEXT_SOURCE_CHARS,
};
use super::service::{self, RestorePageInput};
use crate::core::config::MAX_PAGE_JSON_BODY_BYTES;
use crate::core::error::{
  internal_error_response, json_error, json_error_with_code, not_found_response,
};
use crate::core::state::AppState;
use crate::http::middleware::read_json_with_limit;
use crate::http::page_error_response;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  routing::{delete, get, post},
  Json, Router,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use utoipa::openapi::{RefOr, Schema};

/// Ceiling on the `q` search term (`MAX_SEARCH_QUERY_LENGTH`,
/// `pages.ts:43`), counted in UTF-16 units like JS `.length`.
const MAX_SEARCH_QUERY_LENGTH: usize = 200;
/// Pagination window (`pages.ts:52-55`).
const DEFAULT_PAGE_LIMIT: i64 = 50;
const MIN_PAGE_LIMIT: i64 = 1;
const MAX_PAGE_LIMIT: i64 = 100;
const MIN_PAGE_OFFSET: i64 = 0;
/// Bounded recent-operations window (`recovery.ts:11`).
const MAX_OPERATIONS_RETURNED: i64 = 100;
/// The update schema's custom version message (`schemas/pages.ts:69`):
/// Zod answers it for a missing, non-number, non-integer or
/// below-minimum `version` alike (probed).
const VERSION_REQUIRED_MESSAGE: &str =
  "A page version is required: reload the page and try again";

// ---------------------------------------------------------------------------
// Inline request-body schemas (exact Bun/Zod shapes from the Phase 0
// capture). utoipa's derive cannot reproduce Zod's `anyOf` nullables,
// UUID patterns or safe-integer maxima, so each body type carries a
// hand-written `PartialSchema` returning the capture schema verbatim;
// the parity tests compare the generated spec against the committed
// fixture slices field-by-field.
// ---------------------------------------------------------------------------

const UUID_PATTERN: &str = "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$";
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

pub(crate) fn schema_from(value: Value) -> RefOr<Schema> {
  RefOr::T(serde_json::from_value::<Schema>(value).expect("inline body schema must deserialize"))
}

fn uuid_schema() -> Value {
  json!({"type": "string", "format": "uuid", "pattern": UUID_PATTERN})
}

fn nullable_uuid_schema() -> Value {
  json!({"anyOf": [uuid_schema(), {"type": "null"}]})
}

fn icon_schema() -> Value {
  json!({"anyOf": [
    {"type": "string", "enum": ["note","book","star","heart","idea","question","warning","check","code","file","folder","calendar","link","photo","music","rocket"]},
    {"type": "null"}
  ]})
}

fn color_schema() -> Value {
  json!({"anyOf": [
    {"type": "string", "enum": ["gray","red","pink","grape","violet","blue","cyan","teal","green","lime","yellow","orange"]},
    {"type": "null"}
  ]})
}

fn page_type_schema() -> Value {
  json!({"type": "string", "enum": ["rich","html","diagram","markdown","code","file","render"]})
}

fn create_page_schema() -> Value {
  json!({
    "type": "object",
    "properties": {
      "title": {"type": "string", "minLength": 1, "maxLength": MAX_PAGE_TITLE_LENGTH},
      "pageType": {"default": "rich", "type": "string", "enum": ["rich","html","diagram","markdown","code","file","render"]},
      "content": {"default": "", "type": "string"},
      "parentId": nullable_uuid_schema(),
      "icon": icon_schema(),
      "color": color_schema(),
      "templateId": uuid_schema(),
      "isTemplate": {"type": "boolean"},
      "isSnippet": {"type": "boolean"}
    },
    "required": ["title"]
  })
}

fn int_schema(minimum: i64) -> Value {
  json!({"type": "integer", "minimum": minimum, "maximum": MAX_SAFE_INTEGER})
}

/// `POST /api/pages` body (`CreatePageSchema`).
struct CreatePageBody;
impl utoipa::PartialSchema for CreatePageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(create_page_schema())
  }
}
impl utoipa::ToSchema for CreatePageBody {}

/// `POST /api/pages/batch` body (`BatchCreatePagesSchema`).
struct BatchCreateBody;
impl utoipa::PartialSchema for BatchCreateBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "pages": {"minItems": 1, "maxItems": MAX_BATCH_PAGES, "type": "array", "items": create_page_schema()}
      },
      "required": ["pages"]
    }))
  }
}
impl utoipa::ToSchema for BatchCreateBody {}

fn id_list_body(max_items: usize) -> Value {
  json!({
    "type": "object",
    "properties": {
      "ids": {"minItems": 1, "maxItems": max_items, "type": "array", "items": uuid_schema()}
    },
    "required": ["ids"]
  })
}

/// `POST /api/pages/batch-delete` body (`BatchDeletePagesSchema`).
struct BatchDeleteBody;
impl utoipa::PartialSchema for BatchDeleteBody {
  fn schema() -> RefOr<Schema> {
    schema_from(id_list_body(MAX_BATCH_DELETE_PAGES))
  }
}
impl utoipa::ToSchema for BatchDeleteBody {}

/// `POST /api/pages/batch-restore` body (`BatchRestorePagesSchema`).
struct BatchRestoreBody;
impl utoipa::PartialSchema for BatchRestoreBody {
  fn schema() -> RefOr<Schema> {
    schema_from(id_list_body(MAX_BATCH_RESTORE_PAGES))
  }
}
impl utoipa::ToSchema for BatchRestoreBody {}

/// `POST /api/pages/batch-move` body (`BatchMovePagesSchema`).
struct BatchMoveBody;
impl utoipa::PartialSchema for BatchMoveBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "moves": {
          "minItems": 1, "maxItems": MAX_BATCH_MOVE_PAGES, "type": "array",
          "items": {
            "type": "object",
            "properties": {
              "newParentId": nullable_uuid_schema(),
              "newPosition": int_schema(0),
              "id": uuid_schema()
            },
            "required": ["newParentId", "newPosition", "id"]
          }
        }
      },
      "required": ["moves"]
    }))
  }
}
impl utoipa::ToSchema for BatchMoveBody {}

/// `PATCH /api/pages/{id}` body (`UpdatePageSchema`).
struct UpdatePageBody;
impl utoipa::PartialSchema for UpdatePageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "title": {"type": "string", "minLength": 1, "maxLength": MAX_PAGE_TITLE_LENGTH},
        "content": {"type": "string"},
        "version": int_schema(1),
        "icon": icon_schema(),
        "color": color_schema(),
        "isTemplate": {"type": "boolean"},
        "isSnippet": {"type": "boolean"}
      },
      "required": ["version"]
    }))
  }
}
impl utoipa::ToSchema for UpdatePageBody {}

/// `POST /api/pages/{id}/convert` body (`ConvertPageSchema`).
struct ConvertPageBody;
impl utoipa::PartialSchema for ConvertPageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "targetType": page_type_schema(),
        "expectedVersion": int_schema(1)
      },
      "required": ["targetType", "expectedVersion"]
    }))
  }
}
impl utoipa::ToSchema for ConvertPageBody {}

/// `POST /api/pages/{id}/move` body (`PageMoveSchema`).
struct PageMoveBody;
impl utoipa::PartialSchema for PageMoveBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "newParentId": nullable_uuid_schema(),
        "newPosition": int_schema(0)
      },
      "required": ["newParentId", "newPosition"]
    }))
  }
}
impl utoipa::ToSchema for PageMoveBody {}

/// `PATCH /api/pages/{id}/diagrams/{index}` body
/// (`UpdateDiagramSourceSchema`, `schemas/pages.ts:150-157`).
struct UpdateDiagramSourceBody;
impl utoipa::PartialSchema for UpdateDiagramSourceBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "version": int_schema(1),
        "source": {"type": "string", "maxLength": MAX_TEXT_SOURCE_CHARS},
        "language": {"type": "string", "enum": ["mermaid", "plantuml", "graphviz"]}
      },
      "required": ["version", "source"]
    }))
  }
}
impl utoipa::ToSchema for UpdateDiagramSourceBody {}

// ---------------------------------------------------------------------------
// Query parsing (Hono `c.req.query` semantics: first value wins,
// `+` decodes to space, malformed escapes stay literal)
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| -> Option<u8> {
          match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
          }
        };
        match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
          (Some(hi), Some(lo)) => {
            out.push(hi * 16 + lo);
            i += 3;
          }
          _ => {
            out.push(bytes[i]);
            i += 1;
          }
        }
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

fn query_first<'a>(query: Option<&'a str>, name: &str) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == name {
      return Some(percent_decode(value));
    }
  }
  None
}

/// JS `Number(raw)` for the pagination parameters (`pages.ts:110-111`):
/// whitespace-trimmed, empty is 0, `0x`/`0b`/`0o` literals accepted,
/// anything unparseable is NaN (which the integer check then refuses).
fn js_number(raw: &str) -> f64 {
  let trimmed = raw.trim_matches(is_js_whitespace);
  if trimmed.is_empty() {
    return 0.0;
  }
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
  }
  trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_integer(value: f64) -> bool {
  value.is_finite() && value.fract() == 0.0
}

// ---------------------------------------------------------------------------
// Route-layer validation (Zod first-issue messages, probed against the
// installed Zod build; field order is schema declaration order)
// ---------------------------------------------------------------------------

pub(crate) fn received(value: Option<&Value>) -> &'static str {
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

pub(crate) fn expected_string(value: Option<&Value>) -> Result<String, String> {
  match value.and_then(Value::as_str) {
    Some(s) => Ok(s.to_string()),
    None => Err(format!(
      "Invalid input: expected string, received {}",
      received(value)
    )),
  }
}

pub(crate) fn body_object(body: &Value) -> Result<&Map<String, Value>, String> {
  body.as_object().ok_or_else(|| {
    format!(
      "Invalid input: expected object, received {}",
      received(Some(body))
    )
  })
}

/// Zod v4 string length counts Unicode code points (probed: 200
/// astral characters pass the 200 cap), unlike JS `.length`.
pub(crate) fn check_title(title: &str) -> Result<(), String> {
  let len = title.chars().count();
  if len < 1 {
    return Err("Too small: expected string to have >=1 characters".to_string());
  }
  if len > MAX_PAGE_TITLE_LENGTH {
    return Err(format!(
      "Too big: expected string to have <={MAX_PAGE_TITLE_LENGTH} characters"
    ));
  }
  Ok(())
}

pub(crate) fn enum_error(options: &[&str]) -> String {
  let joined = options
    .iter()
    .map(|option| format!("\"{option}\""))
    .collect::<Vec<_>>()
    .join("|");
  format!("Invalid option: expected one of {joined}")
}

fn page_type_value(value: &Value) -> Result<PageType, String> {
  match value.as_str().and_then(PageType::from_str_exact) {
    Some(page_type) => Ok(page_type),
    None => Err(enum_error(&[
      "rich", "html", "diagram", "markdown", "code", "file", "render",
    ])),
  }
}

fn icon_value(value: &Value) -> Result<NoteIcon, String> {
  match value.as_str().and_then(NoteIcon::from_str_exact) {
    Some(icon) => Ok(icon),
    None => Err(enum_error(&[
      "note", "book", "star", "heart", "idea", "question", "warning", "check", "code", "file",
      "folder", "calendar", "link", "photo", "music", "rocket",
    ])),
  }
}

fn color_value(value: &Value) -> Result<NoteColor, String> {
  match value.as_str().and_then(NoteColor::from_str_exact) {
    Some(color) => Ok(color),
    None => Err(enum_error(&[
      "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime",
      "yellow", "orange",
    ])),
  }
}

fn uuid_string(value: &Value) -> Result<String, String> {
  let text = expected_string(Some(value))?;
  if !is_schema_uuid(&text) {
    return Err("Invalid UUID".to_string());
  }
  Ok(text)
}

/// Optional nullable UUID (`parentId`): absent or `null` is `None`.
fn opt_nullable_uuid(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
  match obj.get(key) {
    None | Some(Value::Null) => Ok(None),
    Some(value) => Ok(Some(uuid_string(value)?)),
  }
}

/// Optional non-nullable UUID (`templateId`): absent is `None`, a
/// present `null` is a type error, as Zod reports it.
fn opt_uuid(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
  match obj.get(key) {
    None => Ok(None),
    Some(value) => Ok(Some(uuid_string(value)?)),
  }
}

fn opt_bool(obj: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
  match obj.get(key) {
    None => Ok(None),
    Some(value) => match value.as_bool() {
      Some(flag) => Ok(Some(flag)),
      None => Err(format!(
        "Invalid input: expected boolean, received {}",
        received(Some(value))
      )),
    },
  }
}

/// JSON number to `i64` when it is integral (Zod `.int()` accepts
/// `1.0`/`1e2`); magnitudes past `i64` saturate, which preserves the
/// comparisons the service makes (version conflict / position clamp).
pub(crate) fn json_int(value: &Value) -> Option<i64> {
  let number = value.as_number()?;
  if let Some(int) = number.as_i64() {
    return Some(int);
  }
  if let Some(unsigned) = number.as_u64() {
    return Some(i64::try_from(unsigned).unwrap_or(i64::MAX));
  }
  let float = number.as_f64()?;
  if float.is_finite() && float.fract() == 0.0 {
    Some(float as i64)
  } else {
    None
  }
}

fn int_field(
  obj: &Map<String, Value>,
  key: &str,
  minimum: i64,
  custom: Option<&str>,
) -> Result<i64, String> {
  let fail = |standard: String| -> String { custom.map_or(standard, str::to_string) };
  let Some(value) = obj.get(key) else {
    return Err(fail(format!(
      "Invalid input: expected number, received {}",
      received(None)
    )));
  };
  if value.as_number().is_none() {
    return Err(fail(format!(
      "Invalid input: expected number, received {}",
      received(Some(value))
    )));
  }
  let Some(int) = json_int(value) else {
    return Err(fail("Invalid input: expected int, received number".to_string()));
  };
  if int < minimum {
    return Err(fail(format!(
      "Too small: expected number to be >={minimum}"
    )));
  }
  Ok(int)
}

fn array_field<'a>(
  obj: &'a Map<String, Value>,
  key: &str,
  min_items: usize,
  max_items: usize,
) -> Result<&'a Vec<Value>, String> {
  let value = obj.get(key);
  let Some(items) = value.and_then(Value::as_array) else {
    return Err(format!(
      "Invalid input: expected array, received {}",
      received(value)
    ));
  };
  if items.len() < min_items {
    return Err(format!(
      "Too small: expected array to have >={min_items} items"
    ));
  }
  if items.len() > max_items {
    return Err(format!(
      "Too big: expected array to have <={max_items} items"
    ));
  }
  Ok(items)
}

fn parse_create_page(body: &Value) -> Result<CreatePageInput, String> {
  let obj = body_object(body)?;
  let title = expected_string(obj.get("title"))?;
  check_title(&title)?;
  let page_type = match obj.get("pageType") {
    None => PageType::Rich,
    Some(value) => page_type_value(value)?,
  };
  let content = match obj.get("content") {
    None => String::new(),
    Some(value) => expected_string(Some(value))?,
  };
  let parent_id = opt_nullable_uuid(obj, "parentId")?;
  let icon = match obj.get("icon") {
    None | Some(Value::Null) => None,
    Some(value) => Some(icon_value(value)?),
  };
  let color = match obj.get("color") {
    None | Some(Value::Null) => None,
    Some(value) => Some(color_value(value)?),
  };
  let template_id = opt_uuid(obj, "templateId")?;
  let is_template = opt_bool(obj, "isTemplate")?;
  let is_snippet = opt_bool(obj, "isSnippet")?;
  Ok(CreatePageInput {
    title,
    page_type,
    content,
    parent_id,
    icon,
    color,
    template_id,
    is_template,
    is_snippet,
  })
}

fn parse_update_page(body: &Value) -> Result<UpdatePageInput, String> {
  let obj = body_object(body)?;
  let title = match obj.get("title") {
    None => None,
    Some(value) => {
      let text = expected_string(Some(value))?;
      check_title(&text)?;
      Some(text)
    }
  };
  let content = match obj.get("content") {
    None => None,
    Some(value) => Some(expected_string(Some(value))?),
  };
  let version = int_field(obj, "version", 1, Some(VERSION_REQUIRED_MESSAGE))?;
  let icon = match obj.get("icon") {
    None => None,
    Some(Value::Null) => Some(None),
    Some(value) => Some(Some(icon_value(value)?)),
  };
  let color = match obj.get("color") {
    None => None,
    Some(Value::Null) => Some(None),
    Some(value) => Some(Some(color_value(value)?)),
  };
  let is_template = opt_bool(obj, "isTemplate")?;
  let is_snippet = opt_bool(obj, "isSnippet")?;
  Ok(UpdatePageInput {
    title,
    content,
    version,
    icon,
    color,
    is_template,
    is_snippet,
  })
}

fn parse_convert_page(body: &Value) -> Result<ConvertPageInput, String> {
  let obj = body_object(body)?;
  let target_type = match obj.get("targetType") {
    Some(value) => page_type_value(value)?,
    None => {
      return Err(enum_error(&[
        "rich", "html", "diagram", "markdown", "code", "file", "render",
      ]))
    }
  };
  let expected_version = int_field(obj, "expectedVersion", 1, None)?;
  Ok(ConvertPageInput {
    target_type,
    expected_version,
  })
}

/// `newParentId` (required key, nullable) then `newPosition` — the
/// single-move field order, reused as the batch item's first two.
fn parse_move_fields(
  obj: &Map<String, Value>,
) -> Result<(Option<String>, i64), String> {
  let new_parent_id = match obj.get("newParentId") {
    None => {
      return Err(format!(
        "Invalid input: expected string, received {}",
        received(None)
      ))
    }
    Some(Value::Null) => None,
    Some(value) => Some(uuid_string(value)?),
  };
  let new_position = int_field(obj, "newPosition", 0, None)?;
  Ok((new_parent_id, new_position))
}

fn parse_id_list(body: &Value, max_items: usize) -> Result<Vec<String>, String> {
  let obj = body_object(body)?;
  let items = array_field(obj, "ids", 1, max_items)?;
  let mut ids = Vec::with_capacity(items.len());
  for item in items {
    ids.push(uuid_string(item)?);
  }
  Ok(ids)
}

/// `UpdateDiagramSourceSchema` in declaration order (version →
/// source → language), first issue only, messages probed against the
/// installed Zod build: `version` takes the same custom message as
/// the page update for every invalid form; `source` is a string of
/// at most `MAX_TEXT_SOURCE_CHARS` code points (Zod v4 counting);
/// `language` is the closed enum, any other value (including `null`
/// and non-strings) taking the enum message. Unknown keys stripped.
fn parse_update_diagram_source(
  body: &Value,
) -> Result<(i64, String, Option<VisualPageDiagramLanguage>), String> {
  let obj = body_object(body)?;
  let version = int_field(obj, "version", 1, Some(VERSION_REQUIRED_MESSAGE))?;
  let source = expected_string(obj.get("source"))?;
  if source.chars().count() > MAX_TEXT_SOURCE_CHARS {
    return Err(format!(
      "Too big: expected string to have <={MAX_TEXT_SOURCE_CHARS} characters"
    ));
  }
  let language = match obj.get("language") {
    None => None,
    Some(value) => Some(
      value
        .as_str()
        .and_then(VisualPageDiagramLanguage::from_str_exact)
        .ok_or_else(|| enum_error(&["mermaid", "plantuml", "graphviz"]))?,
    ),
  };
  Ok((version, source, language))
}

/// One diagram entry in Bun's wire shape (`diagram-extraction.ts`
/// `toEntry`): `blockId` is omitted entirely when the stored block
/// carries none, never serialised as `null`.
fn diagram_entry_json(entry: &DiagramEntry) -> Value {
  let mut out = Map::new();
  out.insert("index".to_string(), json!(entry.index));
  if let Some(block_id) = &entry.block_id {
    out.insert("blockId".to_string(), Value::String(block_id.clone()));
  }
  out.insert(
    "language".to_string(),
    Value::String(entry.language.as_str().to_string()),
  );
  out.insert("source".to_string(), Value::String(entry.source.clone()));
  out.insert("truncated".to_string(), json!(entry.truncated));
  Value::Object(out)
}

fn validation_error(message: &str) -> Response {
  json_error(StatusCode::BAD_REQUEST, message)
}

pub(crate) async fn read_page_body(req: Request<Body>) -> Result<Value, Response> {
  read_json_with_limit(req, MAX_PAGE_JSON_BODY_BYTES).await
}

// ---------------------------------------------------------------------------
// Handlers — ai-safe operations (annotated; see module docs)
// ---------------------------------------------------------------------------

/// `GET /api/pages` (`pages.ts:80-149`).
#[utoipa::path(
  get,
  path = "/api/pages",
  operation_id = "getApiPages",
  tags = ["ai-safe"],
  summary = "List pages, optionally filtered by a search substring",
  description = "Returns a bounded page list. Pass q to search page text; limit and offset control the window.",
  params(
    ("q" = Option<String>, Query),
    ("limit" = Option<i64>, Query),
    ("offset" = Option<i64>, Query),
    ("template" = Option<String>, Query),
    ("snippet" = Option<String>, Query),
  ),
  responses(
    (status = 200, description = "Page list"),
    (status = 400, description = "Invalid query"),
  )
)]
pub(crate) async fn list_pages(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  // `c.req.query('q') || undefined`: an empty value is no search.
  let search = query_first(query.as_deref(), "q").filter(|value| !value.is_empty());
  if let Some(term) = &search {
    if utf16_len(term) > MAX_SEARCH_QUERY_LENGTH {
      return validation_error(&format!(
        "Search text is limited to {MAX_SEARCH_QUERY_LENGTH} characters. Shorten your search."
      ));
    }
  }
  let limit = match query_first(query.as_deref(), "limit") {
    None => DEFAULT_PAGE_LIMIT as f64,
    Some(raw) => js_number(&raw),
  };
  let offset = match query_first(query.as_deref(), "offset") {
    None => MIN_PAGE_OFFSET as f64,
    Some(raw) => js_number(&raw),
  };
  if !is_integer(limit)
    || limit < MIN_PAGE_LIMIT as f64
    || limit > MAX_PAGE_LIMIT as f64
    || !is_integer(offset)
    || offset < MIN_PAGE_OFFSET as f64
  {
    return validation_error(&format!(
      "Invalid pagination: limit must be an integer from {MIN_PAGE_LIMIT} to {MAX_PAGE_LIMIT} and offset a non-negative integer"
    ));
  }
  let template_raw = query_first(query.as_deref(), "template");
  let snippet_raw = query_first(query.as_deref(), "snippet");
  if (template_raw.is_some() && template_raw.as_deref() != Some("true"))
    || (snippet_raw.is_some() && snippet_raw.as_deref() != Some("true"))
  {
    return validation_error("Invalid filter: template and snippet accept only 'true'");
  }
  let options = ListPagesOptions {
    search,
    limit: limit as i64,
    offset: offset as i64,
    template: template_raw.as_deref() == Some("true"),
    snippet: snippet_raw.as_deref() == Some("true"),
  };
  match service::list_pages(&state.db, &options).await {
    Ok(result) => Json(json!({"pages": result.pages, "total": result.total})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages` (`pages.ts:151-190`).
#[utoipa::path(
  post,
  path = "/api/pages",
  operation_id = "postApiPages",
  tags = ["ai-safe"],
  summary = "Create a page",
  description = "Creates one page of any of the four canonical types. Content is validated against that type.",
  request_body(content = inline(CreatePageBody), content_type = "application/json"),
  responses(
    (status = 201, description = "Created page"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn create_page(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_create_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_page(&state.db, &input).await {
    Ok(page) => (StatusCode::CREATED, Json(json!({"page": page}))).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/batch` (`pages.ts:195-229`).
#[utoipa::path(
  post,
  path = "/api/pages/batch",
  operation_id = "postApiPagesBatch",
  tags = ["ai-safe"],
  summary = "Create several related pages atomically",
  description = "Creates multiple pages in one transaction. If any item fails validation, no page is created.",
  request_body(content = inline(BatchCreateBody), content_type = "application/json"),
  responses(
    (status = 201, description = "Created pages"),
    (status = 400, description = "Invalid input; nothing was created"),
  )
)]
pub(crate) async fn create_pages_batch(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let inputs = match (|| -> Result<Vec<CreatePageInput>, String> {
    let obj = body_object(&body)?;
    let items = array_field(obj, "pages", 1, MAX_BATCH_PAGES)?;
    let mut inputs = Vec::with_capacity(items.len());
    for item in items {
      inputs.push(parse_create_page(item)?);
    }
    Ok(inputs)
  })() {
    Ok(inputs) => inputs,
    Err(message) => return validation_error(&message),
  };
  match service::create_pages_batch(&state.db, &inputs).await {
    Ok(pages) => (StatusCode::CREATED, Json(json!({"pages": pages}))).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/batch-delete` (`pages.ts:237-265`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-delete",
  operation_id = "postApiPagesBatchDelete",
  tags = ["ai-safe"],
  summary = "Move several pages to the trash",
  description = "Soft-deletes multiple pages in one transaction, deepest-first, so every requested living id is trashed — including a descendant whose ancestor is also in the batch. Unknown and already-trashed ids are skipped; skipped ids are those absent from trashedIds.",
  request_body(content = inline(BatchDeleteBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Trashed page ids ({ trashedIds, total })"),
    (status = 400, description = "Invalid input; nothing was trashed"),
  )
)]
pub(crate) async fn batch_delete(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let ids = match parse_id_list(&body, MAX_BATCH_DELETE_PAGES) {
    Ok(ids) => ids,
    Err(message) => return validation_error(&message),
  };
  match service::soft_delete_pages(&state.db, &ids, None).await {
    Ok(trashed_ids) => {
      let total = trashed_ids.len();
      Json(json!({"trashedIds": trashed_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/batch-move` (`pages.ts:272-304`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-move",
  operation_id = "postApiPagesBatchMove",
  tags = ["ai-safe"],
  summary = "Move several pages in the hierarchy",
  description = "Moves multiple pages in one transaction. A move whose page is a descendant of another moved page is dropped (the ancestor move carries its subtree). If any move fails hierarchy validation, no page is moved.",
  request_body(content = inline(BatchMoveBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Moved page ids ({ movedIds, total })"),
    (status = 400, description = "Invalid input or hierarchy conflict; nothing was moved"),
    (status = 404, description = "Page or parent not found; nothing was moved"),
  )
)]
pub(crate) async fn batch_move(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let moves = match (|| -> Result<Vec<BatchMovePageInput>, String> {
    let obj = body_object(&body)?;
    let items = array_field(obj, "moves", 1, MAX_BATCH_MOVE_PAGES)?;
    let mut moves = Vec::with_capacity(items.len());
    for item in items {
      let item_obj = body_object(item)?;
      let (new_parent_id, new_position) = parse_move_fields(item_obj)?;
      let id = match item_obj.get("id") {
        Some(value) => uuid_string(value)?,
        None => {
          return Err(format!(
            "Invalid input: expected string, received {}",
            received(None)
          ))
        }
      };
      moves.push(BatchMovePageInput {
        id,
        new_parent_id,
        new_position,
      });
    }
    Ok(moves)
  })() {
    Ok(moves) => moves,
    Err(message) => return validation_error(&message),
  };
  match service::move_pages(&state.db, &moves).await {
    Ok(moved_ids) => {
      let total = moved_ids.len();
      Json(json!({"movedIds": moved_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/batch-restore` (`pages.ts:313-345`).
#[utoipa::path(
  post,
  path = "/api/pages/batch-restore",
  operation_id = "postApiPagesBatchRestore",
  tags = ["ai-safe"],
  summary = "Restore several trashed pages",
  description = "Restores multiple pages from the trash in one transaction, shallowest-first, so a restored parent is living again before its restored children land under it. Unknown and not-trashed ids are skipped; skipped ids are those absent from restoredIds.",
  request_body(content = inline(BatchRestoreBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Restored page ids ({ restoredIds, total })"),
    (status = 400, description = "Invalid input; nothing was restored"),
    (status = 410, description = "A pre-delete snapshot has expired; nothing was restored"),
  )
)]
pub(crate) async fn batch_restore(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let ids = match parse_id_list(&body, MAX_BATCH_RESTORE_PAGES) {
    Ok(ids) => ids,
    Err(message) => return validation_error(&message),
  };
  match service::restore_pages(&state.db, &ids, None).await {
    Ok(restored_ids) => {
      let total = restored_ids.len();
      Json(json!({"restoredIds": restored_ids, "total": total})).into_response()
    }
    Err(err) => page_error_response(&err),
  }
}

/// `GET /api/pages/{id}` (`pages.ts:357-377`).
#[utoipa::path(
  get,
  path = "/api/pages/{id}",
  operation_id = "getApiPagesById",
  tags = ["ai-safe"],
  summary = "Get a page by id",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Page"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

/// `PATCH /api/pages/{id}` (`pages.ts:628-690`).
#[utoipa::path(
  patch,
  path = "/api/pages/{id}",
  operation_id = "patchApiPagesById",
  tags = ["ai-safe"],
  summary = "Update a page title or content",
  description = "Updates an existing page. The version field is the optimistic-lock token.",
  params(("id" = String, Path)),
  request_body(content = inline(UpdatePageBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Updated page"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn update_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  // Presence rejections run before schema parsing, in Bun's order
  // (`pages.ts:649-666`): the shared schema would strip both keys.
  if let Some(obj) = body.as_object() {
    if obj.contains_key("pageType") {
      return validation_error("Page type conversion is not supported");
    }
    if obj.contains_key("parentId") {
      return validation_error("Use POST /api/pages/:id/move to change page hierarchy");
    }
  }
  let input = match parse_update_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_page(&state.db, &id, &input, None).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

/// `DELETE /api/pages/{id}` (`pages.ts:855-879`).
#[utoipa::path(
  delete,
  path = "/api/pages/{id}",
  operation_id = "deleteApiPagesById",
  tags = ["ai-safe"],
  summary = "Move a page to the trash",
  description = "A reversible soft delete. The page and its recovery data are retained.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Moved to trash"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn delete_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::soft_delete_page(&state.db, &id, None).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/{id}/convert` (`pages.ts:695-739`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/convert",
  operation_id = "postApiPagesByIdConvert",
  tags = ["ai-safe"],
  summary = "Convert a page to another type",
  description = "Version-checked conversion. The expectedVersion field is the optimistic-lock token. Only explicitly implemented pairs are accepted; a lossy conversion returns a warning and keeps the original in revision history.",
  params(("id" = String, Path)),
  request_body(content = inline(ConvertPageBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Converted page, with an optional warning for lossy pairs"),
    (status = 400, description = "Invalid input or unavailable pair"),
    (status = 404, description = "Not found"),
    (status = 409, description = "Version conflict"),
  )
)]
pub(crate) async fn convert_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_convert_page(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::convert_page(&state.db, &id, &input).await {
    Ok(Some(result)) => {
      let mut out = Map::new();
      out.insert(
        "page".to_string(),
        serde_json::to_value(&result.page).unwrap_or(Value::Null),
      );
      if let Some(warning) = &result.warning {
        out.insert("warning".to_string(), Value::String(warning.clone()));
      }
      out.insert(
        "conversion".to_string(),
        json!({
          "from": result.conversion.from.as_str(),
          "to": result.conversion.to.as_str(),
          "lossy": result.conversion.lossy,
        }),
      );
      Json(Value::Object(out)).into_response()
    }
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/{id}/move` (`pages.ts:741-773`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/move",
  operation_id = "postApiPagesByIdMove",
  tags = ["ai-safe"],
  summary = "Move a page in the hierarchy",
  params(("id" = String, Path)),
  request_body(content = inline(PageMoveBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Move result"),
    (status = 400, description = "Invalid input"),
  )
)]
pub(crate) async fn move_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (new_parent_id, new_position) = match (|| -> Result<(Option<String>, i64), String> {
    let obj = body_object(&body)?;
    parse_move_fields(obj)
  })() {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::move_page(&state.db, &id, new_parent_id.as_deref(), new_position).await {
    Ok(result) => Json(json!({
      "page": result.page,
      "originParentId": result.origin_parent_id,
      "originSiblings": result.origin_siblings.iter().map(|s| json!({"id": s.id, "position": s.position})).collect::<Vec<_>>(),
      "destinationParentId": result.destination_parent_id,
      "destinationSiblings": result.destination_siblings.iter().map(|s| json!({"id": s.id, "position": s.position})).collect::<Vec<_>>(),
    }))
    .into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/{id}/duplicate` (`pages.ts:775-795`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/duplicate",
  operation_id = "postApiPagesByIdDuplicate",
  tags = ["ai-safe"],
  summary = "Duplicate a page",
  params(("id" = String, Path)),
  responses(
    (status = 201, description = "Duplicated page"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn duplicate_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::duplicate_page(&state.db, &id).await {
    Ok(Some(page)) => (StatusCode::CREATED, Json(json!({"page": page}))).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/{id}/restore` (`pages.ts:797-831`).
#[utoipa::path(
  post,
  path = "/api/pages/{id}/restore",
  operation_id = "postApiPagesByIdRestore",
  tags = ["ai-safe"],
  summary = "Restore a trashed page",
  description = "Returns a page from the trash, recovering its hierarchy, links and search text.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Restored page"),
    (status = 404, description = "Not found in trash"),
  )
)]
pub(crate) async fn restore_page(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  let revision_id = match service::latest_pre_delete_revision_id(&state.db, &id).await {
    Ok(revision_id) => revision_id,
    Err(err) => return page_error_response(&err),
  };
  let input = RestorePageInput {
    revision_id,
    actor: None,
    require_trashed: true,
  };
  match service::restore_page(&state.db, &id, &input).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found in trash"),
    // Bun's catch-all answers the generic 500 here: this route does
    // not map `RecoveryDataExpiredError` (only the revision-restore
    // and batch-restore routes do). Preserved, not "fixed".
    Err(PageError::RecoveryDataExpired) => internal_error_response(),
    Err(err) => page_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Handlers — diagram sources (ADR-057; annotated ai-safe operations)
// ---------------------------------------------------------------------------

/// `GET /api/pages/{id}/diagrams` (`pages.ts:420-449`): page-not-found
/// (404) before extraction; malformed stored content answers 422
/// rather than an empty list, so corruption stays visible.
#[utoipa::path(
  get,
  path = "/api/pages/{id}/diagrams",
  operation_id = "getApiPagesByIdDiagrams",
  tags = ["ai-safe"],
  summary = "List diagram sources on a page",
  description = "Returns diagram sources addressed by traversal index. Source only; nothing is rendered.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Diagram list"),
    (status = 404, description = "Not found"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn list_diagrams(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => return json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => return page_error_response(&err),
  };
  match extract_diagrams(&page.page_type, &page.content) {
    Ok(diagrams) => {
      let total = diagrams.len();
      let diagrams: Vec<Value> = diagrams.iter().map(diagram_entry_json).collect();
      Json(json!({"diagrams": diagrams, "total": total})).into_response()
    }
    Err(err) => page_error_response(&err),
  }
}

/// `GET /api/pages/{id}/diagrams/{index}` (`pages.ts:451-488`):
/// page-not-found (404) wins over a malformed index (400), which
/// wins over malformed stored content (422), which wins over an
/// out-of-range index (404 "Diagram not found").
#[utoipa::path(
  get,
  path = "/api/pages/{id}/diagrams/{index}",
  operation_id = "getApiPagesByIdDiagramsByIndex",
  tags = ["ai-safe"],
  summary = "Read one diagram source by index",
  description = "Returns the diagram at the traversal index from the list endpoint.",
  params(
    ("id" = String, Path),
    ("index" = String, Path),
  ),
  responses(
    (status = 200, description = "Diagram"),
    (status = 400, description = "Invalid index"),
    (status = 404, description = "Not found"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn get_diagram(
  State(state): State<Arc<AppState>>,
  Path((id, index)): Path<(String, String)>,
) -> Response {
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => return json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => return page_error_response(&err),
  };
  let Some(index) = parse_diagram_index(&index) else {
    return validation_error("Diagram index must be a non-negative integer");
  };
  match extract_diagrams(&page.page_type, &page.content) {
    Ok(diagrams) => match diagrams.get(index) {
      Some(diagram) => Json(json!({"diagram": diagram_entry_json(diagram)})).into_response(),
      None => json_error(StatusCode::NOT_FOUND, "Diagram not found"),
    },
    Err(err) => page_error_response(&err),
  }
}

/// `PATCH /api/pages/{id}/diagrams/{index}` (`pages.ts:498-565`).
/// Precedence mirrors Bun's middleware order exactly: the JSON guard
/// and the Zod validator run before the handler, so a media-type,
/// size or body failure answers before the page is even looked up;
/// inside the handler a missing page (404) wins over a malformed
/// index (400), then malformed stored content (422) / out-of-range
/// index (404), then the shared update path's CAS (409). The edit
/// composes exactly as Bun's handler does — pure content surgery,
/// then the normal page update — so revision capture and search
/// reindex are the shared ones.
#[utoipa::path(
  patch,
  path = "/api/pages/{id}/diagrams/{index}",
  operation_id = "patchApiPagesByIdDiagramsByIndex",
  tags = ["ai-safe"],
  summary = "Update one diagram source by index",
  description = "Rewrites the diagram source at the traversal index from the list endpoint. The version field is the optimistic-lock token from the same read.",
  params(
    ("id" = String, Path),
    ("index" = i64, Path, minimum = 0),
  ),
  request_body(content = inline(UpdateDiagramSourceBody), content_type = "application/json"),
  responses(
    (status = 200, description = "Updated page"),
    (status = 400, description = "Invalid index or body"),
    (status = 404, description = "Not found"),
    (status = 409, description = "Version conflict"),
    (status = 422, description = "Stored content is malformed"),
  )
)]
pub(crate) async fn update_diagram(
  State(state): State<Arc<AppState>>,
  Path((id, index)): Path<(String, String)>,
  req: Request<Body>,
) -> Response {
  let body = match read_page_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (version, source, language) = match parse_update_diagram_source(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  let page = match service::get_page(&state.db, &id).await {
    Ok(Some(page)) => page,
    Ok(None) => return json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => return page_error_response(&err),
  };
  let Some(index) = parse_diagram_index(&index) else {
    return validation_error("Diagram index must be a non-negative integer");
  };
  let new_content = match update_diagram_source(
    &page.page_type,
    &page.content,
    index,
    &source,
    language,
  ) {
    Ok(content) => content,
    Err(err) => return page_error_response(&err),
  };
  let input = UpdatePageInput {
    title: None,
    content: Some(new_content),
    version,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  };
  match service::update_page(&state.db, &page.id, &input, None).await {
    Ok(Some(updated)) => Json(json!({"page": updated})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => page_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Handlers — undocumented operations (mounted, never annotated, so
// they stay out of `/openapi.json` and the AI manifest exactly as
// Bun's `generateSpecs` skip leaves them out)
// ---------------------------------------------------------------------------

/// `GET /api/pages/trash` (`pages.ts:347-355`).
pub(crate) async fn list_trash(State(state): State<Arc<AppState>>) -> Response {
  match service::list_trashed_pages(&state.db).await {
    Ok(result) => Json(json!({"pages": result.pages, "total": result.total})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

fn backlink_entries(entries: &[service::BacklinkEntry]) -> Vec<Value> {
  entries
    .iter()
    .map(|entry| {
      json!({"id": entry.id, "title": entry.title, "snippet": entry.snippet})
    })
    .collect()
}

/// `GET /api/pages/{id}/backlinks` (`pages.ts:569-578`).
pub(crate) async fn list_backlinks(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_backlinks(&state.db, &id).await {
    Ok(entries) => Json(json!({"backlinks": backlink_entries(&entries)})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `GET /api/pages/{id}/links` (`pages.ts:581-590`).
pub(crate) async fn list_links(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_outgoing_links(&state.db, &id).await {
    Ok(entries) => Json(json!({"links": backlink_entries(&entries)})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `GET /api/pages/{id}/revisions` (`pages.ts:594-606`). The
/// existence probe includes trashed pages, as Bun's raw
/// `SELECT 1 FROM pages` does.
pub(crate) async fn list_revisions(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::page_exists_including_trashed(&state.db, &id).await {
    Ok(true) => {}
    Ok(false) => return json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(err) => return page_error_response(&err),
  }
  match service::list_page_revisions(&state.db, &id, None).await {
    Ok(revisions) => Json(json!({"revisions": revisions})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

/// `POST /api/pages/{id}/revisions/{revId}/restore` (`pages.ts:610-626`).
pub(crate) async fn restore_revision(
  State(state): State<Arc<AppState>>,
  Path((id, rev_id)): Path<(String, String)>,
) -> Response {
  let input = RestorePageInput {
    revision_id: Some(rev_id),
    actor: None,
    require_trashed: false,
  };
  match service::restore_page(&state.db, &id, &input).await {
    Ok(Some(page)) => Json(json!({"page": page})).into_response(),
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found in trash"),
    Err(err) => page_error_response(&err),
  }
}

/// `DELETE /api/pages/{id}/permanent` (`pages.ts:833-853`).
pub(crate) async fn permanent_delete(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  if query_first(req.uri().query(), "confirm").as_deref() != Some("permanent") {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Permanent deletion requires confirmation",
      "confirmation_required",
    );
  }
  match service::permanently_delete_page(&state.db, &id, None).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => json_error(StatusCode::NOT_FOUND, "Page not found in trash"),
    Err(err) => page_error_response(&err),
  }
}

/// `GET /api/recovery/operations` (`recovery.ts:24-31`).
pub(crate) async fn list_operations(State(state): State<Arc<AppState>>) -> Response {
  match service::list_recovery_operations(&state.db, MAX_OPERATIONS_RETURNED).await {
    Ok(operations) => Json(json!({"operations": operations})).into_response(),
    Err(err) => page_error_response(&err),
  }
}

// ---------------------------------------------------------------------------
// Routers (mounted by `http/router.rs` under Bun's prefixes)
// ---------------------------------------------------------------------------

/// Wrong-method fallback for every pages MethodRouter: Bun has no
/// 405 — an unmatched method+path falls through to `app.notFound`
/// (`app.ts:402`), the JSON `{"error":"Not found"}` body.
async fn method_not_found() -> Response {
  not_found_response()
}

/// The pages router (`app.route('/api/pages', …)`, `app.ts:274`).
/// Static segments (`batch`, `trash`) win over `{id}` in Axum's
/// matchit tree, as Hono's radix tree resolves them.
pub fn pages_router() -> Router<Arc<AppState>> {
  Router::new()
    .route("/", get(list_pages).post(create_page).fallback(method_not_found))
    .route("/batch", post(create_pages_batch).fallback(method_not_found))
    .route("/batch-delete", post(batch_delete).fallback(method_not_found))
    .route("/batch-move", post(batch_move).fallback(method_not_found))
    .route("/batch-restore", post(batch_restore).fallback(method_not_found))
    .route("/trash", get(list_trash).fallback(method_not_found))
    .route(
      "/{id}",
      get(get_page)
        .patch(update_page)
        .delete(delete_page)
        .fallback(method_not_found),
    )
    .route(
      "/{id}/attachments",
      get(crate::features::attachments::routes::list_page_attachments)
        .fallback(method_not_found),
    )
    .route("/{id}/diagrams", get(list_diagrams).fallback(method_not_found))
    .route(
      "/{id}/diagrams/{index}",
      get(get_diagram)
        .patch(update_diagram)
        .fallback(method_not_found),
    )
    .route("/{id}/backlinks", get(list_backlinks).fallback(method_not_found))
    .route("/{id}/links", get(list_links).fallback(method_not_found))
    .route("/{id}/revisions", get(list_revisions).fallback(method_not_found))
    .route(
      "/{id}/revisions/{revId}/restore",
      post(restore_revision).fallback(method_not_found),
    )
    .route("/{id}/convert", post(convert_page).fallback(method_not_found))
    .route("/{id}/move", post(move_page).fallback(method_not_found))
    .route("/{id}/duplicate", post(duplicate_page).fallback(method_not_found))
    .route("/{id}/restore", post(restore_page).fallback(method_not_found))
    .route(
      "/{id}/permanent",
      delete(permanent_delete).fallback(method_not_found),
    )
}

/// The recovery router (`app.route('/api/recovery', …)`, `app.ts:275`).
pub fn recovery_router() -> Router<Arc<AppState>> {
  Router::new().route("/operations", get(list_operations).fallback(method_not_found))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn inline_body_schemas_round_trip_to_the_capture_shapes() {
    // Each hand-written schema must survive utoipa's Schema
    // (de)serialisation unchanged — the parity tests then compare
    // the generated document against the Phase 0 fixture.
    let create =
      serde_json::to_value(<CreatePageBody as utoipa::PartialSchema>::schema()).expect("serialize");
    let create = create.get("schema").unwrap_or(&create);
    assert_eq!(create["type"], json!("object"));
    assert_eq!(create["required"], json!(["title"]));
    assert_eq!(
      create["properties"]["parentId"]["anyOf"][0]["pattern"],
      json!(UUID_PATTERN)
    );
    let update =
      serde_json::to_value(<UpdatePageBody as utoipa::PartialSchema>::schema()).expect("serialize");
    let update = update.get("schema").unwrap_or(&update);
    assert_eq!(update["required"], json!(["version"]));
    assert_eq!(update["properties"]["version"]["maximum"], json!(MAX_SAFE_INTEGER));
  }

  #[test]
  fn js_number_matches_bun_pagination_parsing() {
    assert_eq!(js_number("10"), 10.0);
    assert_eq!(js_number(""), 0.0);
    assert_eq!(js_number(" 10 "), 10.0);
    assert_eq!(js_number("0x10"), 16.0);
    assert_eq!(js_number("1e2"), 100.0);
    assert!(js_number("abc").is_nan());
    assert!(js_number("10.5").fract() != 0.0);
  }

  #[test]
  fn zod_first_issue_messages_match_the_probed_build() {
    // Create: declaration order title → pageType → parentId.
    assert_eq!(
      parse_create_page(&json!({"title": "", "pageType": "bogus"})).unwrap_err(),
      "Too small: expected string to have >=1 characters"
    );
    assert_eq!(
      parse_create_page(&json!({"title": "t", "parentId": "nope"})).unwrap_err(),
      "Invalid UUID"
    );
    assert_eq!(
      parse_create_page(&json!({"title": "t", "templateId": null})).unwrap_err(),
      "Invalid input: expected string, received null"
    );
    // Unknown keys are stripped, never rejected.
    assert!(parse_create_page(&json!({"title": "t", "bogusKey": 1})).is_ok());
    // Update: every invalid version form takes the custom message.
    for body in [
      json!({"title": "x"}),
      json!({"version": "1"}),
      json!({"version": 0}),
      json!({"version": 1.5}),
      json!({"version": null}),
    ] {
      assert_eq!(
        parse_update_page(&body).unwrap_err(),
        VERSION_REQUIRED_MESSAGE,
        "{body}"
      );
    }
    // Convert/move keep the standard number messages.
    assert_eq!(
      parse_convert_page(&json!({"targetType": "html", "expectedVersion": 1.5})).unwrap_err(),
      "Invalid input: expected int, received number"
    );
    assert_eq!(
      parse_convert_page(&json!({"targetType": "html"})).unwrap_err(),
      "Invalid input: expected number, received undefined"
    );
  }

  #[test]
  fn diagram_edit_body_messages_match_the_probed_build() {
    // Declaration order: version (custom message for every invalid
    // form) → source → language.
    for body in [
      json!({}),
      json!({"source": "x"}),
      json!({"version": 0, "source": "x"}),
      json!({"version": 1.5, "source": "x"}),
      json!({"version": "1", "source": "x"}),
      json!({"version": null, "source": "x"}),
    ] {
      assert_eq!(
        parse_update_diagram_source(&body).unwrap_err(),
        VERSION_REQUIRED_MESSAGE,
        "{body}"
      );
    }
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1})).unwrap_err(),
      "Invalid input: expected string, received undefined"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": 5})).unwrap_err(),
      "Invalid input: expected string, received number"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": null})).unwrap_err(),
      "Invalid input: expected string, received null"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": "x".repeat(100_001)}))
        .unwrap_err(),
      "Too big: expected string to have <=100000 characters"
    );
    // Zod v4 counts code points: 100000 astral characters pass.
    assert!(parse_update_diagram_source(
      &json!({"version": 1, "source": "\u{1F600}".repeat(100_000)})
    )
    .is_ok());
    for language in [json!("bogus"), json!(null), json!(5)] {
      assert_eq!(
        parse_update_diagram_source(
          &json!({"version": 1, "source": "x", "language": language})
        )
        .unwrap_err(),
        "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
        "{language}"
      );
    }
    // Unknown keys stripped; language optional.
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 2, "source": "x", "extra": 1})).unwrap(),
      (2, "x".to_string(), None)
    );
    assert_eq!(
      parse_update_diagram_source(
        &json!({"version": 2, "source": "x", "language": "plantuml"})
      )
      .unwrap()
      .2,
      Some(VisualPageDiagramLanguage::Plantuml)
    );
  }
}
