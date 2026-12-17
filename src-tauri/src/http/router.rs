//! Router composition (Phase 4 Round A) — the Axum counterpart of
//! `createApp` in `src/server/app.ts`. No listener is bound here:
//! `build_router` returns a `Router` usable via `tower::ServiceExt::
//! oneshot` in tests; shell wiring (bind/serve) is Phase 9 and the
//! Phase 1 spike router is untouched.
//!
//! Middleware order mirrors `app.ts` exactly. Hono runs middleware in
//! registration order on the way in and reverse order on the way out;
//! Axum layers wrap in reverse, so the `.layer(...)` calls below are
//! listed innermost-first. Request flow (outermost → innermost):
//!
//! | # | Bun (`app.ts`) | Axum layer | Why the position is load-bearing |
//! |---|---|---|---|
//! | 1 | document-CSP post-middleware (`:153-157`) | `document_csp_middleware` | runs last on the way out, so a route's CSP survives `secureHeaders` |
//! | 2 | nonce (`:167-170`) | `nonce_middleware` | nonce exists in extensions before the static handler runs |
//! | 3 | `secureHeaders` (`:172`) | `security_headers_middleware` | refusals below still carry the full header set |
//! | 4 | `/api/*` no-store (`:203-208`) | `api_cache_middleware` | registered BEFORE the Host guard: a refused `/api` request still carries `no-store` |
//! | 5 | Host + same-origin guard (`:228-242`) | `host_guard`, then `origin_guard` | Host on every request; origin on unsafe methods only |
//! | 6 | routes (`:248-375`), worker CSP (`:382-385`), static (`:387-395`) | handlers + fallback | — |
//!
//! Error handling mirrors `app.onError` (`:397-400`) and
//! `app.notFound` (`:402`) through the typed mappings in
//! `core/error.rs` / `http/mod.rs` and the static fallback's
//! `notFound` body; handlers never panic on user input.

use crate::core::error::Result;
use crate::core::state::AppState;
use crate::features::attachments::routes::attachments_router;
use crate::features::backup::routes::backup_router;
use crate::features::pages::routes::{pages_router, recovery_router};
use crate::features::schedule::routes::schedule_router;
use crate::features::settings::routes::settings_router;
use crate::features::system::diagnostics::{client_debug_events_router, client_errors_router};
use crate::features::system::shutdown::shutdown_router;
use crate::http::middleware::{
  api_cache_middleware, document_csp_middleware, host_guard, nonce_middleware, origin_guard,
  security_headers_middleware,
};
use crate::http::{openapi, static_assets};
use axum::{body::Body, extract::Request, middleware, routing::any, Router};
use std::sync::Arc;

/// Builds the production router for `state`. The OpenAPI document is
/// generated once here (Bun caches one generation, `app.ts:344-355`)
/// and served byte-identically on every read. Returns the generation
/// error instead of serving an empty contract.
pub fn build_router(state: Arc<AppState>) -> Result<Router> {
  let (spec, spec_json) = openapi::generate_spec()?;
  // Spec text as O(1)-cloneable `Bytes`; the tool manifest derived once
  // here instead of per `/api/ai/tools` request.
  let spec_json = axum::body::Bytes::from(spec_json);
  let all_tools = Arc::new(openapi::derive_ai_tools(&spec));

  let all_tools_for_handler = all_tools.clone();
  let state_for_tools = state.clone();
  let spec_json_for_handler = spec_json.clone();

  Ok(
    Router::new()
      .nest("/api/pages", pages_router())
      .nest(
        "/api/import",
        crate::features::import::routes::import_router(),
      )
      .nest("/api/attachments", attachments_router())
      .nest("/api/backup", backup_router())
      .nest("/api/recovery", recovery_router())
      .nest("/api/schedule", schedule_router())
      .nest("/api/settings", settings_router())
      .nest("/api/shutdown", shutdown_router())
      .nest("/api/client-errors", client_errors_router())
      .nest("/api/client-debug-events", client_debug_events_router())
      .route("/health", any(openapi::health))
      .route(
        "/openapi.json",
        any(move |req: Request<Body>| {
          let spec_json = spec_json_for_handler.clone();
          async move { openapi::openapi_json(spec_json, req).await }
        }),
      )
      .route(
        "/api/ai/tools",
        any(move |req: Request<Body>| {
          let tools = all_tools_for_handler.clone();
          let state = state_for_tools.clone();
          async move { openapi::ai_tools(tools, state, req).await }
        }),
      )
      .fallback(any(static_assets::serve_static))
      .with_state(state.clone())
      // Innermost first (see the order table above): origin guard,
      // Host guard, /api cache fill, secure headers, nonce, document CSP.
      .layer(middleware::from_fn(origin_guard))
      .layer(middleware::from_fn_with_state(state.clone(), host_guard))
      .layer(middleware::from_fn(api_cache_middleware))
      .layer(middleware::from_fn(security_headers_middleware))
      .layer(middleware::from_fn(nonce_middleware))
      .layer(middleware::from_fn(document_csp_middleware)),
  )
}
