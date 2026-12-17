//! Client-error validation and its handler — port of
//! `ClientErrorSchema` (`src/shared/schemas/client-error.ts:26-39`),
//! probed against the installed Zod build. Unknown fields are
//! stripped (non-strict object); the route answers one generic
//! `Invalid report` for every schema failure, so only accept/reject
//! parity matters.

use super::body::read_diagnostics_body;
use super::scrub::scrub_field;
use crate::core::config::MAX_CLIENT_ERROR_BODY_BYTES;
use crate::core::error::json_error;
use crate::core::state::AppState;
use axum::{
  body::Body,
  extract::{Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

const CLIENT_ERROR_EVENTS: [&str; 8] = [
  "react_error_boundary",
  "window_error",
  "unhandled_rejection",
  "rich_note_parse_error",
  "rich_note_save_error",
  "rich_note_init_error",
  "html_preview_error",
  "render_mount_execute",
];

const CLIENT_ERROR_PAGE_TYPES: [&str; 4] = ["rich", "html", "dashboard", "unknown"];

pub(super) struct ClientErrorReport {
  event: String,
  pub(super) page_type: String,
  component: Option<String>,
  error_name: Option<String>,
  error_message: Option<String>,
  stack_location: Option<String>,
  correlation_id: String,
}

/// Zod v4 string lengths count Unicode code points (probed: 100
/// astral characters pass a 100 cap, 101 refuse).
fn codepoint_len(value: &str) -> usize {
  value.chars().count()
}

/// Optional bounded string: `Some(None)` absent, `Some(Some(s))`
/// present and valid, `None` invalid (wrong type — `null` included —
/// or over the cap).
fn optional_bounded_string(
  obj: &Map<String, Value>,
  key: &str,
  max: usize,
) -> Option<Option<String>> {
  match obj.get(key) {
    None => Some(None),
    Some(Value::String(s)) if codepoint_len(s) <= max => Some(Some(s.clone())),
    _ => None,
  }
}

fn is_correlation_id(value: &str) -> bool {
  let len = codepoint_len(value);
  (4..=64).contains(&len)
    && value
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Zod v4 `z.string().datetime()` (probed): exactly
/// `YYYY-MM-DDTHH:mm:ss[.fraction]Z` — uppercase `T`/`Z`, no offset,
/// seconds required — with a real Gregorian calendar date
/// (2024-02-30 and 2023-02-29 refuse; 2000-02-29 passes).
pub(super) fn is_valid_zod_datetime(value: &str) -> bool {
  let b = value.as_bytes();
  if b.len() < 20
    || b[4] != b'-'
    || b[7] != b'-'
    || b[10] != b'T'
    || b[13] != b':'
    || b[16] != b':'
    || b[b.len() - 1] != b'Z'
  {
    return false;
  }
  let digits = |range: std::ops::Range<usize>| -> Option<u32> {
    let mut n: u32 = 0;
    for &byte in &b[range] {
      if !byte.is_ascii_digit() {
        return None;
      }
      n = n * 10 + u32::from(byte - b'0');
    }
    Some(n)
  };
  let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
    digits(0..4),
    digits(5..7),
    digits(8..10),
    digits(11..13),
    digits(14..16),
    digits(17..19),
  ) else {
    return false;
  };
  if b.len() > 20 {
    // Fractional seconds: '.' plus at least one digit before the Z.
    if b[19] != b'.'
      || b[20..b.len() - 1].is_empty()
      || !b[20..b.len() - 1].iter().all(|c| c.is_ascii_digit())
    {
      return false;
    }
  }
  if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
    return false;
  }
  let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
  let days_in_month = match month {
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    4 | 6 | 9 | 11 => 30,
    2 => {
      if leap {
        29
      } else {
        28
      }
    }
    _ => return false,
  };
  (1..=days_in_month).contains(&day)
}

pub(super) fn parse_client_error(body: &Value) -> Option<ClientErrorReport> {
  let obj = body.as_object()?;
  let event = obj.get("event")?.as_str()?;
  if !CLIENT_ERROR_EVENTS.contains(&event) {
    return None;
  }
  // `pageType` defaults to 'unknown' when absent; a present null or
  // unknown value is a schema failure (probed).
  let page_type = match obj.get("pageType") {
    None => "unknown".to_string(),
    Some(Value::String(s)) if CLIENT_ERROR_PAGE_TYPES.contains(&s.as_str()) => s.clone(),
    _ => return None,
  };
  let component = optional_bounded_string(obj, "component", 100)?;
  let error_name = optional_bounded_string(obj, "errorName", 120)?;
  let error_message = optional_bounded_string(obj, "errorMessage", 300)?;
  let stack_location = optional_bounded_string(obj, "stackLocation", 200)?;
  let correlation_id = obj.get("correlationId")?.as_str()?;
  if !is_correlation_id(correlation_id) {
    return None;
  }
  if let Some(ts) = obj.get("clientTimestamp") {
    match ts.as_str() {
      Some(s) if is_valid_zod_datetime(s) => {}
      _ => return None,
    }
  }
  Some(ClientErrorReport {
    event: event.to_string(),
    page_type,
    component,
    error_name,
    error_message,
    stack_location,
    correlation_id: correlation_id.to_string(),
  })
}

/// `POST /api/client-errors` (`client-errors.ts:65-114`): validate,
/// scrub, log one `client_error` warn line, answer the correlation id.
pub(crate) async fn post_client_error(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_diagnostics_body(
    req,
    MAX_CLIENT_ERROR_BODY_BYTES,
    &state.client_error_limiter,
    "Too many reports",
  )
  .await
  {
    Ok(body) => body,
    Err(response) => return response,
  };
  let Some(report) = parse_client_error(&body) else {
    return json_error(StatusCode::BAD_REQUEST, "Invalid report");
  };
  let secrets = [state.shutdown_token.clone()];
  let mut context: Vec<(&str, Value)> = vec![
    ("event", json!("client_error")),
    ("report", json!(report.event)),
    ("pageType", json!(report.page_type)),
  ];
  if let Some(component) = &report.component {
    context.push(("component", json!(scrub_field(component, &secrets))));
  }
  if let Some(error_name) = &report.error_name {
    context.push(("errorName", json!(scrub_field(error_name, &secrets))));
  }
  if let Some(error_message) = &report.error_message {
    context.push(("errorMessage", json!(scrub_field(error_message, &secrets))));
  }
  if let Some(stack_location) = &report.stack_location {
    context.push((
      "stackLocation",
      json!(scrub_field(stack_location, &secrets)),
    ));
  }
  context.push(("correlationId", json!(report.correlation_id)));
  state.logger.warn("Client error report", &context);
  Json(json!({"ok": true, "id": report.correlation_id})).into_response()
}
