//! Client diagnostics HTTP routes (Phase 5 Round C) — port of
//! `src/server/routes/client-errors.ts` and
//! `src/server/routes/client-debug-events.ts`, mounted at
//! `/api/client-errors` and `/api/client-debug-events`.
//!
//! Placement: Bun keeps these as route modules over the shared
//! `logging/` sink; the Rust sink already lives in `core/logging.rs`
//! (Phase 2 port of `logging/rotating-sink.ts`), so this feature owns
//! only the routes, their validation, scrubbing and rate limiting —
//! exactly the plan §2.2 `features/system/` slice.
//!
//! Bun's refusal order is preserved exactly (it differs from the
//! shared JSON reader in `http/middleware/limits.rs`, so this module
//! carries its own reader): same-origin → `application/json`
//! substring → Content-Length ceiling → raw byte ceiling → rolling
//! rate limit → JSON parse → schema. Every refusal body is Bun's
//! diagnostics-specific wording (`Expected application/json`,
//! `Payload too large`, `Too many reports`/`Too many batches`,
//! `Invalid JSON`, `Invalid report`/`Invalid batch`), never the
//! shared reader's 415/`Request body too large` forms.
//!
//! Storage semantics are Bun's: accepted client errors go through
//! the injected `Logger` as one `warn` line (`Client error report`,
//! `event: "client_error"`) into `logs/rtwiki.log`; accepted debug
//! events append one JSONL line per event (event fields in schema
//! order, `session` merged last) to `logs/rtwiki-debug.jsonl` via
//! the rotating sink (`bootstrap.ts:456-468`). There is deliberately
//! no endpoint that reads either file back.
//!
//! OpenAPI: Bun annotates neither route (no `describeRoute`), so
//! both stay out of `/openapi.json` and the AI manifest — mounted
//! here without utoipa annotations, exactly as Bun omits them.

use crate::core::config::{
  CLIENT_DEBUG_MAX_EVENTS_PER_BATCH, MAX_CLIENT_DEBUG_BODY_BYTES, MAX_CLIENT_ERROR_BODY_BYTES,
};
use crate::core::error::json_error;
use crate::core::logging::{LoggerOptions, RotatingJsonlSink};
use crate::core::state::AppState;
use crate::http::middleware::limits::declared_content_length;
use crate::http::middleware::origin::is_same_origin;
use axum::{
  body::Body,
  extract::{Request, State},
  http::{header, StatusCode},
  response::{IntoResponse, Response},
  routing::post,
  Json, Router,
};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Rolling-window rate limiter — port of `createRateLimiter`
// (`src/server/utils/shared.ts:25-34`)
// ---------------------------------------------------------------------------

/// Bounded rolling-window rate limiter. Retains only timestamps
/// inside the current window, so memory stays proportional to the
/// configured maximum. A refused hit is not recorded; an admitted
/// hit is recorded even if the request later fails validation,
/// exactly as Bun's closure behaves.
pub struct RateLimiter {
  max_hits: usize,
  window: Duration,
  hits: Mutex<Vec<Instant>>,
}

impl RateLimiter {
  pub fn new(max_hits: usize, window: Duration) -> Self {
    Self {
      max_hits,
      window,
      hits: Mutex::new(Vec::new()),
    }
  }

  /// True when the hit is admitted (and recorded).
  pub fn allow(&self) -> bool {
    let now = Instant::now();
    let Ok(mut hits) = self.hits.lock() else {
      return false;
    };
    hits.retain(|timestamp| now.duration_since(*timestamp) < self.window);
    if hits.len() >= self.max_hits {
      return false;
    }
    hits.push(now);
    true
  }
}

// ---------------------------------------------------------------------------
// Debug-event sink — port of the `DebugEventSink` interface
// (`routes/client-debug-events.ts:15-17`) and its production wiring
// (`bootstrap.ts:460-468`)
// ---------------------------------------------------------------------------

/// Where validated debug events are persisted. Production uses the
/// rotating JSONL file sink; tests inject in-memory collectors.
pub trait DebugEventSink: Send + Sync {
  fn append(&self, event: &Value);
}

/// Shared debug-event sink handle held by `AppState`.
pub type SharedDebugEventSink = Arc<dyn DebugEventSink>;

/// The production sink: one JSON line per event appended to
/// `logs/rtwiki-debug.jsonl` through the bounded rotating sink
/// (`RotatingJsonlSink`, `bootstrap.ts:460-463`).
pub struct RotatingDebugEventSink {
  sink: RotatingJsonlSink,
}

impl RotatingDebugEventSink {
  pub fn new(file_path: PathBuf, options: LoggerOptions) -> Self {
    Self {
      sink: RotatingJsonlSink::new(file_path, options),
    }
  }
}

impl DebugEventSink for RotatingDebugEventSink {
  fn append(&self, event: &Value) {
    // `JSON.stringify(event)` in Bun; a serialization failure here is
    // impossible for a validated JSON value, and the sink itself
    // degrades to a terminal warning on filesystem failure.
    let _ = self.sink.append_line(&event.to_string());
  }
}

// ---------------------------------------------------------------------------
// Scrubbing — ports of `scrubField` (`client-errors.ts:26-39`) and
// `scrubToken` (`client-debug-events.ts:29-36`)
// ---------------------------------------------------------------------------

fn scrub_secrets(value: &str, secrets: &[String]) -> String {
  let mut scrubbed = value.to_string();
  for secret in secrets {
    if !secret.is_empty() {
      scrubbed = scrubbed.replace(secret.as_str(), "[redacted]");
    }
  }
  scrubbed
}

/// Removes known secrets, control characters and excess whitespace
/// from an accepted client-error field.
fn scrub_field(value: &str, secrets: &[String]) -> String {
  let scrubbed = scrub_secrets(value, secrets);
  // Control runs become one space, whitespace runs collapse to one
  // space, and the result is trimmed — Bun's three replaces in order.
  let mut out = String::with_capacity(scrubbed.len());
  let mut in_space = false;
  for ch in scrubbed.chars() {
    let ch = if (ch <= '\u{1f}') || ch == '\u{7f}' { ' ' } else { ch };
    if ch.is_whitespace() {
      if !in_space {
        out.push(' ');
        in_space = true;
      }
    } else {
      out.push(ch);
      in_space = false;
    }
  }
  out.trim().to_string()
}

/// Scrubs known secrets from an accepted debug-event token field
/// (no control/whitespace normalization, as in Bun).
fn scrub_token(value: &str, secrets: &[String]) -> String {
  scrub_secrets(value, secrets)
}

// ---------------------------------------------------------------------------
// Diagnostics body reader (Bun order; see module docs)
// ---------------------------------------------------------------------------

async fn read_diagnostics_body(
  req: Request<Body>,
  max_bytes: usize,
  limiter: &RateLimiter,
  too_many_message: &str,
) -> Result<Value, Response> {
  if !is_same_origin(&req) {
    return Err(json_error(StatusCode::FORBIDDEN, "Forbidden"));
  }
  let content_type = req
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("")
    .to_lowercase();
  if !content_type.contains("application/json") {
    return Err(json_error(
      StatusCode::BAD_REQUEST,
      "Expected application/json",
    ));
  }
  if let Some(declared) = req
    .headers()
    .get(header::CONTENT_LENGTH)
    .and_then(|v| v.to_str().ok())
    .and_then(declared_content_length)
  {
    if declared > max_bytes as f64 {
      return Err(json_error(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large"));
    }
  }
  let bytes = match axum::body::to_bytes(req.into_body(), max_bytes).await {
    Ok(bytes) => bytes,
    Err(_) => {
      return Err(json_error(StatusCode::PAYLOAD_TOO_LARGE, "Payload too large"));
    }
  };
  if !limiter.allow() {
    return Err(json_error(StatusCode::TOO_MANY_REQUESTS, too_many_message));
  }
  // Bun decodes with replacement semantics (`c.req.text()`), so
  // invalid UTF-8 inside a JSON string parses with U+FFFD; an empty
  // body fails JSON.parse and answers `Invalid JSON` here (unlike
  // the shared reader's `Empty request body`).
  let text = String::from_utf8_lossy(&bytes);
  match serde_json::from_str::<Value>(&text) {
    Ok(value) => Ok(value),
    Err(_) => Err(json_error(StatusCode::BAD_REQUEST, "Invalid JSON")),
  }
}

/// Wrong-method fallback for the diagnostics roots: Bun answers
/// every non-POST method on `/` with 405 (`client-errors.ts:116-119`,
/// `client-debug-events.ts:115-118`).
async fn method_not_allowed() -> Response {
  json_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed")
}

// ---------------------------------------------------------------------------
// Client-error validation — port of `ClientErrorSchema`
// (`src/shared/schemas/client-error.ts:26-39`), probed against the
// installed Zod build. Unknown fields are stripped (non-strict
// object); the route answers one generic `Invalid report` for every
// schema failure, so only accept/reject parity matters.
// ---------------------------------------------------------------------------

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

struct ClientErrorReport {
  event: String,
  page_type: String,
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
fn is_valid_zod_datetime(value: &str) -> bool {
  let b = value.as_bytes();
  if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[b.len() - 1] != b'Z' {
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
    if b[19] != b'.' || b[20..b.len() - 1].is_empty() || !b[20..b.len() - 1].iter().all(|c| c.is_ascii_digit()) {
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

fn parse_client_error(body: &Value) -> Option<ClientErrorReport> {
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
    context.push(("stackLocation", json!(scrub_field(stack_location, &secrets))));
  }
  context.push(("correlationId", json!(report.correlation_id)));
  state.logger.warn("Client error report", &context);
  Json(json!({"ok": true, "id": report.correlation_id})).into_response()
}

// ---------------------------------------------------------------------------
// Debug-event validation — port of `DebugEventBatchSchema` /
// `DebugEventSchema` (`src/shared/schemas/debug-events.ts:140-172`),
// probed against the installed Zod build. STRICT objects: unknown
// fields reject at both levels; the route answers one generic
// `Invalid batch` for every schema failure.
// ---------------------------------------------------------------------------

const DEBUG_EVENT_CATEGORIES: [&str; 6] = ["ui", "editor", "autosave", "preview", "navigation", "error"];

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
  "ts", "cat", "evt", "pageId", "targetId", "tabId", "field", "rev", "gen", "len", "hash",
  "durMs", "result", "code",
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
  (8..=64).contains(&len) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// `^[0-9a-f]{8}$` (`safeHash`, `debug-events.ts:135`).
fn is_safe_hash(value: &str) -> bool {
  value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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

fn optional_safe_int(
  obj: &Map<String, Value>,
  key: &str,
  nonnegative: bool,
) -> Option<()> {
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
  if obj.keys().any(|key| !DEBUG_EVENT_FIELDS.contains(&key.as_str())) {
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
fn parse_debug_batch(body: &Value) -> Option<(String, Vec<&Map<String, Value>>)> {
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
    return json_error(StatusCode::BAD_REQUEST, "Invalid batch");
  };
  let secrets = [state.shutdown_token.clone()];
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
        record.insert(field.to_string(), Value::String(scrub_token(&s, &secrets)));
      }
    }
    record.insert("session".to_string(), Value::String(session.clone()));
    state.debug_event_sink.append(&Value::Object(record));
  }
  Json(json!({"ok": true, "accepted": accepted})).into_response()
}

// ---------------------------------------------------------------------------
// Routers (mounted by `http/router.rs` under Bun's prefixes)
// ---------------------------------------------------------------------------

/// The client-errors router (`app.route('/api/client-errors', …)`,
/// `app.ts:325-328`).
pub fn client_errors_router() -> Router<Arc<AppState>> {
  Router::new().route(
    "/",
    post(post_client_error).fallback(method_not_allowed),
  )
}

/// The client-debug-events router
/// (`app.route('/api/client-debug-events', …)`, `app.ts:331-334`).
pub fn client_debug_events_router() -> Router<Arc<AppState>> {
  Router::new().route(
    "/",
    post(post_client_debug_events).fallback(method_not_allowed),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rate_limiter_matches_bun_rolling_window() {
    let limiter = RateLimiter::new(2, Duration::from_secs(60));
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow());
    let expired = RateLimiter::new(1, Duration::from_millis(1));
    assert!(expired.allow());
    std::thread::sleep(Duration::from_millis(5));
    assert!(expired.allow(), "hits older than the window expire");
  }

  #[test]
  fn scrub_field_matches_bun() {
    let secrets = vec!["tok123".to_string()];
    assert_eq!(scrub_field("Comp tok123 tail", &secrets), "Comp [redacted] tail");
    assert_eq!(scrub_field("a\u{1}b\t c  d", &secrets), "a b c d");
    assert_eq!(scrub_field("  padded  ", &secrets), "padded");
    assert_eq!(scrub_field("", &secrets), "");
    assert_eq!(scrub_token("page-tok123-tail", &secrets), "page-[redacted]-tail");
    assert_eq!(scrub_token("a\u{1}b", &secrets), "a\u{1}b", "token scrub keeps controls");
  }

  #[test]
  fn zod_datetime_matches_probed_shape() {
    for ok in [
      "2024-01-01T00:00:00Z",
      "2024-01-01T00:00:00.123Z",
      "2024-01-01T00:00:00.1234567890Z",
      "2024-02-29T00:00:00Z",
      "2000-02-29T00:00:00Z",
      "0000-01-01T00:00:00Z",
      "9999-12-31T23:59:59Z",
    ] {
      assert!(is_valid_zod_datetime(ok), "{ok}");
    }
    for bad in [
      "2024-01-01",
      "2024-01-01T00:00:00+02:00",
      "2024-01-01T00:00:00",
      "2024-01-01t00:00:00Z",
      "2024-01-01T00:00:00z",
      "2024-01-01 00:00:00Z",
      "2024-02-30T00:00:00Z",
      "2023-02-29T00:00:00Z",
      "1900-02-29T00:00:00Z",
      "2024-13-01T00:00:00Z",
      "2024-01-01T24:00:00Z",
      "2024-01-01T00:00:60Z",
      "2024-01-01T00:00Z",
      "2024-01-01T00:00:00.Z",
    ] {
      assert!(!is_valid_zod_datetime(bad), "{bad}");
    }
  }

  #[test]
  fn client_error_validation_matches_probed_schema() {
    let base = json!({"event": "window_error", "correlationId": "abcd1234"});
    assert!(parse_client_error(&base).is_some());
    assert_eq!(parse_client_error(&base).expect("valid").page_type, "unknown");
    for bad in [
      json!({"event": "nope", "correlationId": "abcd1234"}),
      json!({"event": "window_error", "correlationId": "abc"}),
      json!({"event": "window_error", "correlationId": "ab_cd"}),
      json!({"event": "window_error", "correlationId": "abcd1234", "pageType": null}),
      json!({"event": "window_error", "correlationId": "abcd1234", "component": null}),
      json!({"event": "window_error", "correlationId": "abcd1234", "clientTimestamp": "2024-01-01T00:00:00+02:00"}),
      json!({"event": "window_error", "correlationId": "abcd1234", "component": "x".repeat(101)}),
      json!(["not", "an", "object"]),
      json!(null),
    ] {
      assert!(parse_client_error(&bad).is_none(), "{bad}");
    }
    // Unknown fields are stripped, not refused.
    let with_unknown = json!({"event": "window_error", "correlationId": "abcd1234", "evil": "x"});
    assert!(parse_client_error(&with_unknown).is_some());
    // Code-point lengths: 100 astral characters pass, 101 refuse.
    let astral = "\u{1F600}".repeat(100);
    let ok = json!({"event": "window_error", "correlationId": "abcd1234", "component": astral});
    assert!(parse_client_error(&ok).is_some());
    let astral101 = "\u{1F600}".repeat(101);
    let bad = json!({"event": "window_error", "correlationId": "abcd1234", "component": astral101});
    assert!(parse_client_error(&bad).is_none());
  }

  #[test]
  fn debug_batch_validation_matches_probed_schema() {
    let ev = json!({"ts": 1, "cat": "ui", "evt": "ui_tab_select"});
    let batch = |events: Value| json!({"session": "a1b2c3d4", "events": events});
    assert!(parse_debug_batch(&batch(json!([ev]))).is_some());
    for bad in [
      batch(json!([{"ts": 0, "cat": "ui", "evt": "ui_tab_select"}])),
      batch(json!([{"ts": 1.5, "cat": "ui", "evt": "ui_tab_select"}])),
      batch(json!([{"ts": "1", "cat": "ui", "evt": "ui_tab_select"}])),
      batch(json!([{"ts": 9007199254740992u64, "cat": "ui", "evt": "ui_tab_select"}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "autosave_success"}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "free_form_label"}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "evil": 1}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "pageId": null}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "hash": "DEADBEEF"}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "rev": -1}])),
      batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": -0.1}])),
      batch(json!([])),
      json!({"session": "a1b2c3d", "events": [ev]}),
      json!({"session": "a1b2c3d4", "events": [ev], "evil": 1}),
    ] {
      assert!(parse_debug_batch(&bad).is_none(), "{bad}");
    }
    assert!(parse_debug_batch(&batch(json!([{"ts": 9007199254740991u64, "cat": "ui", "evt": "ui_tab_select"}]))).is_some());
    assert!(parse_debug_batch(&batch(json!([{"ts": 1, "cat": "ui", "evt": "ui_tab_select", "durMs": 0, "rev": -0.0}]))).is_some());
    let hundred: Vec<Value> = (0..100).map(|_| ev.clone()).collect();
    assert!(parse_debug_batch(&batch(json!(hundred))).is_some());
    let hundred_one: Vec<Value> = (0..101).map(|_| ev.clone()).collect();
    assert!(parse_debug_batch(&batch(json!(hundred_one))).is_none());
  }
}
