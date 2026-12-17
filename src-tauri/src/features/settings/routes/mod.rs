//! Settings HTTP routes (Phase 5 Round A) — port of
//! `src/server/routes/settings.ts`, mounted at `/api/settings`.
//!
//! HTTP/extractors only: every PUT reads the body through the shared
//! Round A reader under the settings family's private 4 KiB ceiling
//! (`MAX_SETTINGS_BODY_BYTES`, `routes/settings.ts:29`), validates
//! with Bun's exact hand-written messages and merge semantics, then
//! calls the service. The same-origin refusal Bun repeats per-route
//! (`routes/settings.ts:81` etc.) is already applied app-wide by the
//! origin guard in `http/router.rs`, exactly as Bun's app-level guard
//! (`app.ts:238-240`) fires before these handlers — so it is not
//! duplicated here.
//!
//! OpenAPI: Bun documents only the four GET reads (`ai-safe`); the
//! PUT writes carry no `describeRoute` metadata and stay out of
//! `/openapi.json` and the AI manifest, exactly as Bun omits them.

mod body;
mod handlers;
mod router;
mod themes;

/// Small bodies only: a port number and a close-behavior string never
/// need more than a few bytes; anything larger is rejected before
/// parsing (`MAX_SETTINGS_BODY_BYTES`, `routes/settings.ts:29`).
pub(super) const MAX_SETTINGS_BODY_BYTES: usize = 4096;

pub use router::settings_router;

// The `utoipa::path` macro generates one hidden `__path_*` type per
// annotated handler beside the handler. `http/openapi/spec.rs` names
// them through this module path, so they are re-exported here.
pub(crate) use handlers::{
  __path_get_ai_tools_settings, __path_get_appearance_settings, __path_get_desktop_settings,
  __path_get_server_settings,
};

#[cfg(test)]
mod tests;
