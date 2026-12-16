//! System slice (plan §2.2 `features/system/`): client diagnostics
//! and the shutdown token routes (Phase 5 Round C). `/health` stays
//! in `http/openapi.rs` with the other app-level handlers, as
//! ported in Phase 4.

pub mod diagnostics;
pub mod shutdown;

pub use diagnostics::{
  client_debug_events_router, client_errors_router, DebugEventSink, RateLimiter,
  RotatingDebugEventSink, SharedDebugEventSink,
};
pub use shutdown::{shutdown_router, timing_safe_equal_strings};
