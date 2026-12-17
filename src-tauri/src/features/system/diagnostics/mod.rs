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

mod body;
mod client_errors;
mod debug_events;
mod rate_limit;
mod router;
mod scrub;
mod sink;

pub use rate_limit::RateLimiter;
pub use router::{client_debug_events_router, client_errors_router};
pub use sink::{DebugEventSink, RotatingDebugEventSink, SharedDebugEventSink};

#[cfg(test)]
mod tests;
