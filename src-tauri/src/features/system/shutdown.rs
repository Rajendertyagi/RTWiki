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
//! - Every other method on `/` → `405 {"error":"Method not allowed","code":"method_not_allowed"}`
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
use crate::core::error::{json_error, not_found_response, ApiErrorCode};
use crate::core::shutdown_intent::LifecycleCause;
use crate::core::state::{AppState, ShutdownAction};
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

/// Byte-level constant-time comparison with an optimizer barrier.
///
/// `std::hint::black_box` is an **optimization barrier, not a formal
/// constant-time guarantee**: it stops LLVM from turning the XOR
/// accumulator into an early-exit comparison in release builds, but it
/// does not promise branch-free machine code on every target. The
/// non-empty and length checks stay exactly as Bun's
/// `timingSafeEqualStrings` has them (`shutdown.ts:12-20`), so a
/// differing length is rejected before any byte is compared and the
/// length itself still leaks — accepted Bun parity, not an oversight.
/// The empty check fails closed: an absent header and an unconfigured
/// token must never compare equal.
fn timing_safe_equal_bytes(a: &[u8], b: &[u8]) -> bool {
  if a.is_empty() || b.is_empty() || a.len() != b.len() {
    return false;
  }
  let mut diff: u8 = 0;
  for (x, y) in a.iter().zip(b.iter()) {
    // The barrier keeps the accumulator opaque to LLVM so it cannot
    // rewrite the loop as an early-exit comparison.
    diff |= std::hint::black_box(x ^ y);
  }
  std::hint::black_box(diff) == 0
}

/// `GET /api/shutdown/token` (`shutdown.ts:42-47`).
pub(crate) async fn get_shutdown_token(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  if !is_same_origin(&req) {
    return json_error(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, "Forbidden");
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
    return json_error(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, "Forbidden");
  }
  let provided: &[u8] = req
    .headers()
    .get(SHUTDOWN_TOKEN_HEADER)
    .map(|v| v.as_bytes())
    .unwrap_or(&[]);
  if !timing_safe_equal_bytes(provided, state.shutdown_token.as_bytes()) {
    return json_error(
      StatusCode::FORBIDDEN,
      ApiErrorCode::Forbidden,
      "Invalid shutdown token",
    );
  }
  // Fire-and-forget: record `StopServer` with `UserStop` cause on the shared
  // `ShutdownIntent`; the persistent coordinator owns completion (`M2`, `GC-H4`).
  state
    .shutdown_intent
    .request_with_cause(ShutdownAction::StopServer, LifecycleCause::UserStop);
  (
    StatusCode::ACCEPTED,
    Json(json!({"status": "shutting_down"})),
  )
    .into_response()
}

/// Bun's `router.all('/')` 405 for every non-POST method on the root.
async fn method_not_allowed() -> Response {
  json_error(
    StatusCode::METHOD_NOT_ALLOWED,
    ApiErrorCode::MethodNotAllowed,
    "Method not allowed",
  )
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

  // The XOR accumulator must reject a difference at the first, middle
  // and last byte alike: a position-dependent result would mean the
  // barrier rewrite reintroduced an early exit.
  #[test]
  fn timing_safe_equal_bytes_rejects_first_middle_last_difference() {
    let token = *b"0123456789abcdef";
    assert!(timing_safe_equal_bytes(&token, &token));
    for index in [0, token.len() / 2, token.len() - 1] {
      let mut other = token;
      other[index] ^= 0x01;
      assert!(
        !timing_safe_equal_bytes(&token, &other),
        "difference at byte {index} must not compare equal"
      );
    }
  }

  #[test]
  fn timing_safe_equal_bytes_is_fail_closed_and_length_sensitive() {
    assert!(!timing_safe_equal_bytes(b"", b""));
    assert!(!timing_safe_equal_bytes(b"", b"token"));
    assert!(!timing_safe_equal_bytes(b"token", b""));
    assert!(!timing_safe_equal_bytes(b"token", b"tokens"));
    assert!(!timing_safe_equal_bytes(b"tokens", b"token"));
  }

  // The route compares the `x-rtwiki-shutdown-token` header bytes
  // (`&[u8]`) against `AppState::shutdown_token` (`String::as_bytes`):
  // prove that exact pair still compares correctly through the barrier.
  #[test]
  fn timing_safe_equal_bytes_compares_route_token_types() {
    let configured = String::from("8f14e45f-ceea-467f-a8e1-8b6b0d1f2a3c");
    let header = configured.as_bytes().to_vec();
    assert!(timing_safe_equal_bytes(&header, configured.as_bytes()));

    let wrong = b"8f14e45f-ceea-467f-a8e1-8b6b0d1f2a3d";
    assert!(!timing_safe_equal_bytes(wrong, configured.as_bytes()));
    assert!(!timing_safe_equal_bytes(&[], configured.as_bytes()));
  }
}
