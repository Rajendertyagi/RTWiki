//! The diagnostics routers, mounted by `http/router.rs` under Bun's
//! prefixes.

use super::body::method_not_allowed;
use super::client_errors::post_client_error;
use super::debug_events::post_client_debug_events;
use crate::core::state::AppState;
use axum::{routing::post, Router};
use std::sync::Arc;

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
