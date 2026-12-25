//! Worker-process hard timeout (plan §6.3/§6.4 exit gate).
//!
//! A started `spawn_blocking` task cannot be cancelled, so `tokio::time::
//! timeout` alone is not evidence of a parser deadline. Instead the parent
//! spawns this same executable with [`WORKER_FLAG`] and speaks a framed
//! protocol over its stdin/stdout with a deadline. On expiry the parent
//! kills the child and reaps it with `wait()`, returning a timeout refusal.
//! The integration test in `tests/parser_worker.rs` proves the normal
//! round-trip, reuse, replacement and the kill-on-deadline path.
//!
//! Workers are persistent: one process serves many requests in a loop until
//! its stdin closes or its idle timeout expires, and the pool reuses it.
//!
//! Framing: `u64 LE header_len | header JSON | raw bytes` in;
//! `u64 LE payload_len | header JSON | image blobs` out (see `wire.rs`).
//! Images cross the pipe as raw length-prefixed blobs indexed by the header
//! instead of base64 inside the JSON.

mod job;
mod pool;
mod pool_io;
mod pool_retire;
mod process;
mod wire;

pub use pool::{ParserWorkerPool, WorkerReport};
pub use pool_retire::ParserRetireResult;
pub use process::run_worker;

/// CLI flag selecting worker mode. Checked in `main.rs` before the Tauri
/// run starts.
pub const WORKER_FLAG: &str = "--rtwiki-parser-worker";

/// Default parser-worker concurrency. Bun has no equivalent constant (its
/// single-threaded server serializes parses implicitly); this named Rust
/// constant bounds simultaneous worker processes for the one-desktop-user
/// budget. Configurable via [`ParserWorkerPool::new`].
pub const DEFAULT_PARSER_WORKER_CONCURRENCY: usize = 2;

/// Parser id of the documented test hook: sleeps instead of parsing so the
/// kill-on-deadline path can be proven deterministically. Recognized only
/// when `RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST=1` is set in the worker's
/// environment (the integration test sets it on the child it spawns);
/// production never sets it and never requests this id.
pub const SLOW_TEST_PARSER_ID: &str = "test-slow";
const SLOW_TEST_ENV: &str = "RTWIKI_PARSER_WORKER_ALLOW_SLOW_TEST";

#[cfg(test)]
mod tests;
