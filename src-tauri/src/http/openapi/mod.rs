//! OpenAPI document and AI tool manifest (Phase 4 tasks 11–13) —
//! port of `src/server/openapi/index.ts` plus the `/health`,
//! `/openapi.json` and `/api/ai/tools` handlers from `src/server/app.ts`.
//!
//! Production rules carried from the Phase 1 parity gaps (plan §3.1):
//! - `operationId`s are pinned camelCase at the annotation site
//!   (Round B routes follow `getHealth` here);
//! - parameters and request bodies are declared explicitly/inline at
//!   the annotation site, never derived from handler signatures;
//! - the manifest is derived from the generated spec by the
//!   `ai-safe` tag — there is no second hand-authored tool list, and
//!   no caller-supplied `?group=`/`?enabled=` override (that was
//!   spike-only and must not ship);
//! - derivation preserves Bun's spec iteration order (no sorting).
//!
//! Round A shipped only `/health` (untagged); Round B adds the
//! thirteen documented `ai-safe` page operations from
//! `features/pages/routes.rs`, Round C the three diagram
//! operations, Phase 5 Round A the four schedule reads and four
//! settings reads (Bun documents no writes for either family), and
//! Phase 5 Round B the page-attachments read plus the three
//! attachment reads (upload and `/markdown` stay deferred to
//! Phase 7, absent here exactly as they are unmounted).
//! Undocumented operations are never annotated, so —
//! as with Bun's `generateSpecs` skip — they stay out of the
//! document and the manifest entirely. `/health` itself is
//! unannotated too: Bun's document has no `/health` path at all
//! (the route carries no `describeRoute` metadata), so the Rust
//! document must not invent one (Round C correction).

mod handlers;
mod spec;
mod tools;

pub use handlers::{ai_tools, health, openapi_json, HEALTH_ROUTE};
pub use spec::generate_spec;
pub use tools::{derive_ai_tools, tool_group_for_path};

#[cfg(test)]
mod tests;
