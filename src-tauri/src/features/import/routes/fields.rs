//! Field validation (`ImportFieldsSchema`, `FileNoteRevisionFieldsSchema`).

use super::multipart::MultipartForm;
use crate::features::import::models::{AttachToPage, ImportIntent};
use crate::features::pages::models::{is_schema_uuid, NoteColor, NoteIcon, PageType};
use crate::features::pages::routes::{check_title, enum_error, received};
use serde_json::Value;

/// The text fields of the import multipart body.
#[derive(Debug, Default, Clone)]
pub(super) struct ImportFields {
  pub(super) title: Option<String>,
  pub(super) parent_id: Option<String>,
  pub(super) source: Option<String>,
  pub(super) intent: Option<ImportIntent>,
  pub(super) target_type: Option<PageType>,
  pub(super) icon: Option<NoteIcon>,
  pub(super) color: Option<NoteColor>,
  pub(super) items: Option<String>,
}

pub(super) fn icon_enum_error() -> String {
  enum_error(&[
    "note", "book", "star", "heart", "idea", "question", "warning", "check", "code", "file",
    "folder", "calendar", "link", "photo", "music", "rocket",
  ])
}

pub(super) fn color_enum_error() -> String {
  enum_error(&[
    "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime", "yellow",
    "orange",
  ])
}

pub(super) fn page_type_enum_error() -> String {
  enum_error(&[
    "rich", "html", "diagram", "markdown", "code", "file", "render",
  ])
}

/// Which occurrence of a repeated multipart text field wins.
///
/// Hono's `parseBody` overwrites with the **last** value, which is what the
/// single-file route reads (`body.title`). The preview route parses with
/// `{ all: true }` and takes the **first** string of each key
/// (`firstString`, `routes/import.ts:185-193`), so the two routes genuinely
/// disagree and the difference is preserved rather than unified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldValuePolicy {
  Last,
  First,
}

pub(super) fn field_text(
  form: &MultipartForm,
  name: &str,
  policy: FieldValuePolicy,
) -> Option<String> {
  match policy {
    FieldValuePolicy::Last => form.last_text(name),
    FieldValuePolicy::First => form.first_text(name),
  }
}

/// Validates the import text fields in schema declaration order
/// (`ImportFieldsSchema`, `routes/import.ts:86-100`). Unknown fields are
/// stripped, as Zod's default object does.
pub(super) fn validate_import_fields(
  form: &MultipartForm,
  policy: FieldValuePolicy,
) -> Result<ImportFields, String> {
  let mut fields = ImportFields::default();
  if let Some(title) = field_text(form, "title", policy) {
    check_title(&title)?;
    fields.title = Some(title);
  }
  if let Some(parent_id) = field_text(form, "parentId", policy) {
    if !is_schema_uuid(&parent_id) {
      return Err("Invalid UUID".to_string());
    }
    fields.parent_id = Some(parent_id);
  }
  fields.source = field_text(form, "source", policy);
  if let Some(intent) = field_text(form, "intent", policy) {
    fields.intent = Some(
      ImportIntent::from_str_exact(&intent)
        .ok_or_else(|| enum_error(&["convert", "attach", "file-note"]))?,
    );
  }
  if let Some(target) = field_text(form, "targetType", policy) {
    fields.target_type = Some(PageType::from_str_exact(&target).ok_or_else(page_type_enum_error)?);
  }
  if let Some(icon) = field_text(form, "icon", policy) {
    fields.icon = Some(NoteIcon::from_str_exact(&icon).ok_or_else(icon_enum_error)?);
  }
  if let Some(color) = field_text(form, "color", policy) {
    fields.color = Some(NoteColor::from_str_exact(&color).ok_or_else(color_enum_error)?);
  }
  fields.items = field_text(form, "items", policy);
  Ok(fields)
}

/// One per-item override (`ImportItemFieldsSchema`).
#[derive(Debug, Clone, Default)]
pub(super) struct ImportItemFields {
  pub(super) title: Option<String>,
  pub(super) intent: Option<ImportIntent>,
  pub(super) target_type: Option<PageType>,
  pub(super) target_page_id: Option<String>,
  pub(super) expected_version: Option<i64>,
  pub(super) content: Option<String>,
}

/// Parses the optional JSON `items` field into index-aligned overrides
/// (`parseItems`, `routes/import.ts:102-116`).
pub(super) fn parse_items(text: Option<&str>) -> Result<Vec<ImportItemFields>, String> {
  let Some(text) = text else {
    return Ok(Vec::new());
  };
  let raw: Value =
    serde_json::from_str(text).map_err(|_| "The import items must be valid JSON.".to_string())?;
  let Value::Array(items) = raw else {
    return Err(format!(
      "Invalid input: expected array, received {}",
      received(Some(&raw))
    ));
  };
  items.iter().map(parse_item_object).collect()
}

/// One per-item override (`ImportItemFieldsSchema`), shared by the `items`
/// field and the confirm body so both paths validate identically.
pub(super) fn parse_item_object(value: &Value) -> Result<ImportItemFields, String> {
  let Value::Object(object) = value else {
    return Err(format!(
      "Invalid input: expected object, received {}",
      received(Some(value))
    ));
  };
  let mut fields = ImportItemFields::default();
  if let Some(value) = object.get("title") {
    let title = expected_json_string(value)?;
    check_title(&title)?;
    fields.title = Some(title);
  }
  if let Some(value) = object.get("intent") {
    let text = expected_json_string(value)?;
    fields.intent = Some(
      ImportIntent::from_str_exact(&text)
        .ok_or_else(|| enum_error(&["convert", "attach", "file-note"]))?,
    );
  }
  if let Some(value) = object.get("targetType") {
    let text = expected_json_string(value)?;
    fields.target_type = Some(PageType::from_str_exact(&text).ok_or_else(page_type_enum_error)?);
  }
  if let Some(value) = object.get("targetPageId") {
    let text = expected_json_string(value)?;
    if !is_schema_uuid(&text) {
      return Err("Invalid UUID".to_string());
    }
    fields.target_page_id = Some(text);
  }
  if let Some(value) = object.get("expectedVersion") {
    fields.expected_version = Some(expected_json_int(value, 1)?);
  }
  if let Some(value) = object.get("content") {
    fields.content = Some(expected_json_string(value)?);
  }
  Ok(fields)
}

pub(super) fn expected_json_string(value: &Value) -> Result<String, String> {
  match value.as_str() {
    Some(text) => Ok(text.to_string()),
    None => Err(format!(
      "Invalid input: expected string, received {}",
      received(Some(value))
    )),
  }
}

pub(super) fn expected_json_int(value: &Value, minimum: i64) -> Result<i64, String> {
  if value.as_number().is_none() {
    return Err(format!(
      "Invalid input: expected number, received {}",
      received(Some(value))
    ));
  }
  let Some(number) = value.as_number() else {
    unreachable!()
  };
  let Some(int) = number
    .as_i64()
    .or_else(|| number.as_u64().and_then(|v| i64::try_from(v).ok()))
    .or_else(|| {
      number
        .as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0)
        .map(|f| f as i64)
    })
  else {
    return Err("Invalid input: expected int, received number".to_string());
  };
  if int < minimum {
    return Err(format!("Too small: expected number to be >={minimum}"));
  }
  Ok(int)
}

/// Resolved per-file options after applying an item override to the
/// top-level fields (`ResolvedImportOptions`).
#[derive(Debug, Default, Clone)]
pub(super) struct ResolvedImportOptions {
  pub(super) intent: Option<ImportIntent>,
  pub(super) target_type: Option<PageType>,
  pub(super) title: Option<String>,
  pub(super) content: Option<String>,
  pub(super) attach_to_page: Option<AttachToPage>,
}

pub(super) fn resolve_options(
  base: &ImportFields,
  item: Option<&ImportItemFields>,
) -> ResolvedImportOptions {
  let intent = item.and_then(|i| i.intent).or(base.intent);
  let target_type = item.and_then(|i| i.target_type).or(base.target_type);
  let title = item
    .and_then(|i| i.title.clone())
    .or_else(|| base.title.clone());
  let content = item.and_then(|i| i.content.clone());
  let attach_to_page = match (intent, item) {
    (Some(ImportIntent::Attach), Some(item)) => match (&item.target_page_id, item.expected_version)
    {
      (Some(page_id), Some(expected_version)) => Some(AttachToPage {
        page_id: page_id.clone(),
        expected_version,
      }),
      _ => None,
    },
    _ => None,
  };
  ResolvedImportOptions {
    intent,
    target_type,
    title,
    content,
    attach_to_page,
  }
}

/// The source used when the client omits the optional `source` field.
pub(super) const DEFAULT_SOURCE_TEXT: &str = r#"{"kind":"file"}"#;

/// Parses the optional JSON `source` field before any bytes are examined
/// (`parseSource`, `routes/import.ts:163-183`). Returns the error and code.
pub(super) fn parse_source(
  text: &str,
) -> Result<(), (String, crate::core::error::ApiErrorCode)> {
  use crate::core::error::ApiErrorCode;
  let raw: Value = serde_json::from_str(text).map_err(|_| {
    (
      "The import source must be valid JSON.".to_string(),
      ApiErrorCode::InvalidField,
    )
  })?;
  let Value::Object(object) = &raw else {
    return Err((
      format!(
        "Invalid input: expected object, received {}",
        received(Some(&raw))
      ),
      ApiErrorCode::InvalidField,
    ));
  };
  match object.get("kind").and_then(Value::as_str) {
    Some("file") => Ok(()),
    Some("paste") | Some("api") => Err((
      "This import source is not supported.".to_string(),
      ApiErrorCode::UnsupportedSource,
    )),
    _ => Err((
      "Invalid discriminator value. Expected 'file' | 'paste' | 'api'".to_string(),
      ApiErrorCode::InvalidField,
    )),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  /// One object through the array entry point (`parse_items`).
  fn parse_through_array(value: &Value) -> Result<Vec<ImportItemFields>, String> {
    parse_items(Some(&Value::Array(vec![value.clone()]).to_string()))
  }

  /// The confirm body and the multipart `items` field share one per-item
  /// parser: every object must be accepted or refused identically, with the
  /// same message, so the two routes cannot drift apart.
  #[test]
  fn parse_item_object_matches_the_items_array_path() {
    let cases = vec![
      json!({}),
      json!({
        "title": "keep",
        "intent": "attach",
        "targetType": "rich",
        "targetPageId": "00000000-0000-4000-8000-000000000000",
        "expectedVersion": 3,
        "content": "x"
      }),
      json!({"title": ""}),
      json!({"title": 7}),
      json!({"intent": "unknown"}),
      json!({"targetType": "unknown"}),
      json!({"targetPageId": "not-a-uuid"}),
      json!({"expectedVersion": 0}),
      json!({"expectedVersion": "1"}),
      json!({"content": false}),
      json!(null),
      json!([1]),
    ];
    for case in cases {
      let shared = parse_item_object(&case);
      let array = parse_through_array(&case);
      match (&shared, &array) {
        (Ok(one), Ok(many)) => {
          assert_eq!(many.len(), 1);
          assert_eq!(format!("{one:?}"), format!("{:?}", many[0]), "{case}");
        }
        (Err(one), Err(many)) => assert_eq!(one, many, "{case}"),
        _ => panic!("the two paths disagree for {case}: {shared:?} vs {array:?}"),
      }
    }
  }
}
