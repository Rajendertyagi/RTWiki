//! Schedule HTTP routes (Phase 5 Round A) — port of
//! `src/server/routes/schedule.ts` and
//! `src/server/routes/schedule-presets.ts`, mounted at
//! `/api/schedule` and `/api/schedule/presets`.
//!
//! HTTP/extractors only: every handler reads the body through the
//! shared Round A reader under the schedule ceiling
//! (`MAX_SCHEDULE_JSON_BODY_BYTES`, 1 MiB — the reader's default),
//! validates it at the route layer with Bun's Zod first-issue
//! messages (probed against the installed Zod build: field
//! declaration order, unknown keys stripped, defaults applied, then
//! the entry schema's `superRefine` cross-field rules), then calls
//! the service. No SQL below this layer.
//!
//! OpenAPI: Bun documents only the four GET reads (`ai-safe`); every
//! write and every preset operation carries no `describeRoute`
//! metadata and stays out of `/openapi.json` and the AI manifest,
//! exactly as Bun omits them. Preset `replace` keeps Bun's
//! `?confirm=permanent` speed bump (`schedule-presets.ts:90-98`) —
//! preserved, not strengthened.

mod handlers_entries;
mod handlers_presets;
mod parse;
mod query;
mod router;
mod validation;

pub use router::{presets_router, schedule_router};

// The `utoipa::path` macro generates one hidden `__path_*` type per
// annotated handler beside the handler. `http/openapi/spec.rs` names
// them through this module path, so they are re-exported here.
pub(crate) use handlers_entries::{
  __path_get_entry, __path_get_reminder, __path_list_entries, __path_list_reminders,
};

#[cfg(test)]
mod tests;
