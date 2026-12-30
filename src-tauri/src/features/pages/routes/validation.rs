use super::*;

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

pub(super) fn page_type_value(value: &Value) -> Result<PageType, String> {
  match value.as_str().and_then(PageType::from_str_exact) {
    Some(page_type) => Ok(page_type),
    None => Err(enum_error(&[
      "rich", "html", "diagram", "markdown", "code", "file", "render",
    ])),
  }
}

pub(super) fn icon_value(value: &Value) -> Result<NoteIcon, String> {
  match value.as_str().and_then(NoteIcon::from_str_exact) {
    Some(icon) => Ok(icon),
    None => Err(enum_error(&[
      "note", "book", "star", "heart", "idea", "question", "warning", "check", "code", "file",
      "folder", "calendar", "link", "photo", "music", "rocket",
    ])),
  }
}

pub(super) fn color_value(value: &Value) -> Result<NoteColor, String> {
  match value.as_str().and_then(NoteColor::from_str_exact) {
    Some(color) => Ok(color),
    None => Err(enum_error(&[
      "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime", "yellow",
      "orange",
    ])),
  }
}

pub(super) fn uuid_string(value: &Value) -> Result<String, String> {
  let text = expected_string(Some(value))?;
  if !is_schema_uuid(&text) {
    return Err("Invalid UUID".to_string());
  }
  Ok(text)
}

/// Optional nullable UUID (`parentId`): absent or `null` is `None`.
pub(super) fn opt_nullable_uuid(
  obj: &Map<String, Value>,
  key: &str,
) -> Result<Option<String>, String> {
  match obj.get(key) {
    None | Some(Value::Null) => Ok(None),
    Some(value) => Ok(Some(uuid_string(value)?)),
  }
}

/// Optional non-nullable UUID (`templateId`): absent is `None`, a
/// present `null` is a type error, as Zod reports it.
pub(super) fn opt_uuid(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
  match obj.get(key) {
    None => Ok(None),
    Some(value) => Ok(Some(uuid_string(value)?)),
  }
}

pub(super) fn opt_bool(obj: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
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
/// `1.0`/`1e2`). Magnitudes past `i64` saturate to `i64::MAX`/`i64::MIN` so
/// [`int_field`] rejects them against `MAX_SAFE_JS_INT` with a range error
/// rather than misreporting them as non-integers.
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

pub(super) fn int_field(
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
    return Err(fail(
      "Invalid input: expected int, received number".to_string(),
    ));
  };
  if int < minimum {
    return Err(fail(format!(
      "Too small: expected number to be >={minimum}"
    )));
  }
  if int > MAX_SAFE_JS_INT {
    return Err(fail(format!(
      "Too big: expected number to be <={MAX_SAFE_JS_INT}"
    )));
  }
  Ok(int)
}

pub(super) fn array_field<'a>(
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

pub(super) fn parse_create_page(body: &Value) -> Result<CreatePageInput, String> {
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

pub(super) fn parse_update_page(body: &Value) -> Result<UpdatePageInput, String> {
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

pub(super) fn parse_convert_page(body: &Value) -> Result<ConvertPageInput, String> {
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
pub(super) fn parse_move_fields(obj: &Map<String, Value>) -> Result<(Option<String>, i64), String> {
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

pub(super) fn parse_id_list(body: &Value, max_items: usize) -> Result<Vec<String>, String> {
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
pub(super) fn parse_update_diagram_source(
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

pub(super) fn validation_error(message: &str) -> Response {
  json_error(
    StatusCode::BAD_REQUEST,
    crate::core::error::ApiErrorCode::InvalidRequest,
    message,
  )
}

// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub(crate) async fn read_page_body(req: Request<Body>) -> Result<Value, Response> {
  read_json_with_limit(req, MAX_PAGE_JSON_BODY_BYTES).await
}

// ---------------------------------------------------------------------------
// Handlers — ai-safe operations (annotated; see module docs)
// ---------------------------------------------------------------------------
