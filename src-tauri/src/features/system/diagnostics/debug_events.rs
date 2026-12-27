//! Debug-event validation and its handler — port of
//! `DebugEventBatchSchema` / `DebugEventSchema`
//! (`src/shared/schemas/debug-events.ts:140-172`), probed against the
//! installed Zod build. STRICT objects: unknown fields reject at both
//! levels; the route answers one generic `Invalid batch` for every
//! schema failure.

use super::body::read_diagnostics_body;
use super::scrub::scrub_token;
use crate::core::config::{CLIENT_DEBUG_MAX_EVENTS_PER_BATCH, MAX_CLIENT_DEBUG_BODY_BYTES};
use crate::core::error::{json_error, ApiErrorCode};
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

const DEBUG_EVENT_CATEGORIES: [&str; 6] =
  ["ui", "editor", "autosave", "preview", "navigation", "error"];

const DEBUG_SOURCE_FIELDS: [&str; 4] = ["preview", "html", "css", "javascript"];

const DEBUG_EVENT_NAMES: [(&str, &[&str]); 6] = [
  (
    "ui",
    &[
      "ui_tree_row_open",
      "ui_subfile_open",
      "ui_card_open",
      "ui_tab_select",
      "ui_tab_reorder",
      "ui_context_menu_action",
      "ui_return_to_preview",
      "ui_refresh_preview",
      "ui_rename_start",
      "ui_rename_commit",
      "ui_rename_cancel",
      "ui_drag_start",
      "ui_drag_hint_changed",
      "ui_drag_drop",
      "ui_drag_cancel",
      "ui_browser_reload_restore",
    ],
  ),
  (
    "editor",
    &[
      "editor_mount",
      "editor_unmount",
      "editor_field_selected",
      "editor_transaction",
      "editor_draft_created",
      "editor_draft_replaced",
      "editor_source_switch_requested",
      "editor_source_switch_completed",
      "editor_stale_update_rejected",
      "editor_block_render_requested",
      "editor_block_render_succeeded",
      "editor_block_render_failed",
      "editor_mermaid_lazy_load_failed",
      "editor_format_requested",
      "editor_format_applied",
      "editor_format_failed",
      "editor_language_load_failed",
    ],
  ),
  (
    "autosave",
    &[
      "autosave_scheduled",
      "autosave_cancelled",
      "autosave_flush_requested",
      "autosave_request_started",
      "autosave_success",
      "autosave_failure",
      "autosave_revision_applied",
      "autosave_stale_ignored",
    ],
  ),
  (
    "preview",
    &[
      "preview_render_requested",
      "preview_render_built",
      "preview_iframe_ready",
      "preview_runtime_error",
      "preview_manual_refresh",
      "preview_blank_detected",
    ],
  ),
  (
    "navigation",
    &[
      "nav_tab_opened",
      "nav_tab_activated",
      "nav_tab_closed",
      "nav_active_page_changed",
      "nav_source_view_changed",
      "nav_session_state_stored",
      "nav_session_restored",
      "nav_session_invalid_discarded",
    ],
  ),
  (
    "error",
    &[
      "error_boundary",
      "error_global",
      "error_unhandled_rejection",
      "error_api_failure",
    ],
  ),
];

/// Event fields in schema declaration order (the persisted record
/// order, before `session` is merged last).
const DEBUG_EVENT_FIELDS: [&str; 14] = [
  "ts", "cat", "evt", "pageId", "targetId", "tabId", "field", "rev", "gen", "len", "hash", "durMs",
  "result", "code",
];

/// Token fields scrubbed before persisting (`SCRUBBED_FIELDS`,
/// `client-debug-events.ts:38`); `targetId` is deliberately absent.
const SCRUBBED_FIELDS: [&str; 3] = ["pageId", "tabId", "code"];

fn debug_event_category(event: &str) -> Option<&'static str> {
  DEBUG_EVENT_NAMES
    .iter()
    .find(|(_, names)| names.contains(&event))
    .map(|(category, _)| *category)
}

/// `^[A-Za-z0-9-]{8,64}$` (`idToken`, `debug-events.ts:132`).
fn is_id_token(value: &str) -> bool {
  let len = value.chars().count();
  (8..=64).contains(&len)
    && value
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `^[0-9a-f]{8}$` (`safeHash`, `debug-events.ts:135`).
fn is_safe_hash(value: &str) -> bool {
  value.len() == 8
    && value
      .bytes()
      .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `^[A-Za-z0-9_-]{1,64}$` (`codeToken`, `debug-events.ts:138`).
fn is_code_token(value: &str) -> bool {
  let len = value.chars().count();
  (1..=64).contains(&len)
    && value
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Zod v4 `.int()` (probed): a finite safe integer — `1e20` and
/// `9007199254740992` refuse, `9007199254740991` passes.
fn safe_int(value: &Value) -> Option<f64> {
  let number = value.as_f64()?;
  if number.is_finite() && number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
    Some(number)
  } else {
    None
  }
}

fn optional_id_token(obj: &Map<String, Value>, key: &str) -> Option<()> {
  match obj.get(key) {
    None => Some(()),
    Some(Value::String(s)) if is_id_token(s) => Some(()),
    _ => None,
  }
}

fn optional_safe_int(obj: &Map<String, Value>, key: &str, nonnegative: bool) -> Option<()> {
  match obj.get(key) {
    None => Some(()),
    Some(value) => {
      let n = safe_int(value)?;
      if nonnegative && n < 0.0 {
        return None;
      }
      Some(())
    }
  }
}

fn validate_debug_event(event: &Value) -> Option<()> {
  let obj = event.as_object()?;
  if obj
    .keys()
    .any(|key| !DEBUG_EVENT_FIELDS.contains(&key.as_str()))
  {
    return None;
  }
  // ts: int, positive.
  let ts = safe_int(obj.get("ts")?)?;
  if ts <= 0.0 {
    return None;
  }
  let cat = obj.get("cat")?.as_str()?;
  if !DEBUG_EVENT_CATEGORIES.contains(&cat) {
    return None;
  }
  let evt = obj.get("evt")?.as_str()?;
  // Category/name cross-check (the schema's refine).
  if debug_event_category(evt) != Some(cat) {
    return None;
  }
  optional_id_token(obj, "pageId")?;
  optional_id_token(obj, "targetId")?;
  optional_id_token(obj, "tabId")?;
  if let Some(field) = obj.get("field") {
    match field.as_str() {
      Some(s) if DEBUG_SOURCE_FIELDS.contains(&s) => {}
      _ => return None,
    }
  }
  optional_safe_int(obj, "rev", true)?;
  optional_safe_int(obj, "gen", true)?;
  optional_safe_int(obj, "len", true)?;
  if let Some(hash) = obj.get("hash") {
    match hash.as_str() {
      Some(s) if is_safe_hash(s) => {}
      _ => return None,
    }
  }
  if let Some(dur) = obj.get("durMs") {
    let n = dur.as_f64()?;
    if !n.is_finite() || n < 0.0 {
      return None;
    }
  }
  if let Some(result) = obj.get("result") {
    match result.as_str() {
      Some("ok" | "error" | "cancelled" | "rejected" | "stale" | "skipped") => {}
      _ => return None,
    }
  }
  if let Some(code) = obj.get("code") {
    match code.as_str() {
      Some(s) if is_code_token(s) => {}
      _ => return None,
    }
  }
  Some(())
}

/// Validates the batch envelope and every event; on success returns
/// the session id and the events in wire order.
pub(super) fn parse_debug_batch(body: &Value) -> Option<(String, Vec<&Map<String, Value>>)> {
  let obj = body.as_object()?;
  if obj.keys().any(|key| key != "session" && key != "events") {
    return None;
  }
  let session = obj.get("session")?.as_str()?;
  if !is_id_token(session) {
    return None;
  }
  let events = obj.get("events")?.as_array()?;
  if events.is_empty() || events.len() > CLIENT_DEBUG_MAX_EVENTS_PER_BATCH {
    return None;
  }
  let mut parsed = Vec::with_capacity(events.len());
  for event in events {
    validate_debug_event(event)?;
    parsed.push(event.as_object().expect("validated above"));
  }
  Some((session.to_string(), parsed))
}

/// `POST /api/client-debug-events` (`client-debug-events.ts:65-113`):
/// validate strictly, scrub the token fields, append one record per
/// event with the session merged last.
pub(crate) async fn post_client_debug_events(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_diagnostics_body(
    req,
    MAX_CLIENT_DEBUG_BODY_BYTES,
    &state.client_debug_limiter,
    "Too many batches",
  )
  .await
  {
    Ok(body) => body,
    Err(response) => return response,
  };
  let Some((session, events)) = parse_debug_batch(&body) else {
    return json_error(
      StatusCode::BAD_REQUEST,
      ApiErrorCode::InvalidRequest,
      "Invalid batch",
    );
  };
  let secrets: &[&str] = &[state.shutdown_token.as_str()];
  let accepted = events.len();
  for event in events {
    let mut record = Map::new();
    for field in DEBUG_EVENT_FIELDS {
      if let Some(value) = event.get(field) {
        record.insert(field.to_string(), value.clone());
      }
    }
    for field in SCRUBBED_FIELDS {
      if let Some(Value::String(s)) = record.get(field).cloned() {
        record.insert(field.to_string(), Value::String(scrub_token(&s, secrets)));
      }
    }
    record.insert("session".to_string(), Value::String(session.clone()));
    state.debug_event_sink.append(&Value::Object(record));
  }
  Json(json!({"ok": true, "accepted": accepted})).into_response()
}
