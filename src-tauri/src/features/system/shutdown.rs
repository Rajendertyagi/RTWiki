//! Shutdown HTTP routes (Phase 5 Round C) — port of
//! `src/server/routes/shutdown.ts`, mounted at `/api/shutdown`.
//!
//! - `GET /api/shutdown/token` → the per-process shutdown token
//!   (same-origin only; no token is required to fetch it, exactly
//!   as Bun gates it — `shutdown.ts:42-47`).
//! - `POST /api/shutdown` → same-origin + constant-time token
//!   comparison against the `x-rtwiki-shutdown-token` header, then
//!   the shutdown signal fires and the route answers
//!   `202 {"status":"shutting_down"}` (`shutdown.ts:49-62`).
//! - Every other method on `/` → `405 {"error":"Method not allowed"}`
//!   (Bun's `router.all('/')`); every other method on `/token`
//!   falls through to the router `notFound` body, as Bun's does.
//!
//! Phase 9 hook: Bun's route calls
//! `coordinator.requestShutdown()` fire-and-forget
//! (`shutdown-coordinator.ts` — stop accepting → bounded drain →
//! full save → close DB → clear clean-exit marker → close logger).
//! The Rust route cancels the `CancellationToken` held in
//! `AppState` instead; the shell lifecycle (Phase 9) observes that
//! one signal and runs the same sequence. No second shutdown
//! mechanism is introduced here, and nothing in this module exits
//! the process — tests assert the token semantics and that the
//! signal fired.
//!
//! OpenAPI: Bun annotates neither route, so both stay out of
//! `/openapi.json` and the AI manifest (asserted by
//! `tests/openapi-ai-tools.test.ts:260` on the Bun side).

use crate::core::config::SHUTDOWN_TOKEN_HEADER;
use crate::core::error::{json_error, not_found_response};
use crate::core::state::AppState;
use crate::http::middleware::origin::is_same_origin;
use axum::{
  body::Body,
  extract::{Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  routing::{get, post},
  Json, Router,
};
use serde_json::json;
use std::sync::Arc;

/// Constant-time token comparison (`timingSafeEqualStrings`,
/// `shutdown.ts:12-20`): fail closed on empty (an absent header and
/// an unconfigured token must never compare equal), fail on
/// differing byte lengths, otherwise compare without early exit.
pub fn timing_safe_equal_strings(a: &str, b: &str) -> bool {
  timing_safe_equal_bytes(a.as_bytes(), b.as_bytes())
}

fn timing_safe_equal_bytes(a: &[u8], b: &[u8]) -> bool {
  if a.is_empty() || b.is_empty() || a.len() != b.len() {
    return false;
  }
  let mut diff: u8 = 0;
  for (x, y) in a.iter().zip(b.iter()) {
    diff |= x ^ y;
  }
  diff == 0
}

/// `GET /api/shutdown/token` (`shutdown.ts:42-47`).
pub(crate) async fn get_shutdown_token(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  if !is_same_origin(&req) {
    return json_error(StatusCode::FORBIDDEN, "Forbidden");
  }
  Json(json!({"token": state.shutdown_token})).into_response()
}

/// `POST /api/shutdown` (`shutdown.ts:49-62`): the app-wide origin
/// guard has already refused cross-origin unsafe methods in
/// production (with its `code` body); the handler-level check is
/// Bun's own and is kept so the route is correct standalone.
pub(crate) async fn post_shutdown(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  if !is_same_origin(&req) {
    return json_error(StatusCode::FORBIDDEN, "Forbidden");
  }
  let provided: &[u8] = req
    .headers()
    .get(SHUTDOWN_TOKEN_HEADER)
    .map(|v| v.as_bytes())
    .unwrap_or(&[]);
  if !timing_safe_equal_bytes(provided, state.shutdown_token.as_bytes()) {
    return json_error(StatusCode::FORBIDDEN, "Invalid shutdown token");
  }
  // Fire-and-forget, as Bun's `void coordinator.requestShutdown()`:
  // the route answers immediately; Phase 9 owns completion.
  state.shutdown_signal.cancel();
  (
    StatusCode::ACCEPTED,
    Json(json!({"status": "shutting_down"})),
  )
    .into_response()
}

/// Bun's `router.all('/')` 405 for every non-POST method on the root.
async fn method_not_allowed() -> Response {
  json_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed")
}

/// Wrong-method fallback for `/token`: Bun has no route there, so
/// the request falls through to `app.notFound` (`app.ts:402`).
async fn method_not_found() -> Response {
  not_found_response()
}

/// The shutdown router (`app.route('/api/shutdown', …)`,
/// `app.ts:306-312`).
pub fn shutdown_router() -> Router<Arc<AppState>> {
  Router::new()
    .route("/", post(post_shutdown).fallback(method_not_allowed))
    .route("/token", get(get_shutdown_token).fallback(method_not_found))
}

#[cfg(test)]
mod tests {
  use super::*;

  // Mirrors `tests/shutdown.test.ts:217-254` exactly.
  #[test]
  fn timing_safe_equal_matches_bun() {
    assert!(timing_safe_equal_strings("abc", "abc"));
    assert!(!timing_safe_equal_strings("abc", "abd"));
    // '€' is 3 bytes in UTF-8; 'a' is 1 byte.
    assert!(!timing_safe_equal_strings("a", "€"));
    assert!(!timing_safe_equal_strings("", ""));
    assert!(!timing_safe_equal_strings("", "configured-token"));
    assert!(!timing_safe_equal_strings("provided-token", ""));
    assert!(timing_safe_equal_strings("café", "café"));
  }
}
