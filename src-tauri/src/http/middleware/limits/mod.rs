//! JSON body reader with media-type gate and byte ceiling (Phase 4
//! task 4) — port of `src/server/utils/read-json.ts`, the one shared
//! reader every JSON route family uses.
//!
//! Order is Bun's and load-bearing:
//! 1. media type first (`415`): a CORS-safelisted `text/plain` POST is
//!    dispatched with no preflight from any page; requiring
//!    `application/json` (or a `+json` suffix, parameters ignored)
//!    removes that free pass;
//! 2. `Content-Length` ceiling (`413`) before the body is read;
//! 3. streamed byte ceiling (`413`) — Bun reads the text then measures
//!    it; here the stream is abandoned as soon as the ceiling is
//!    exceeded, so an oversized body is never fully buffered (same
//!    observable refusal, bounded memory);
//! 4. empty body (`400`), then JSON parse (`400`).

mod json;
mod length;

pub(crate) use json::decode_json_lossy;
pub use json::{
  declares_json, read_json, read_json_typed, read_json_with_limit, read_json_with_limit_typed,
  JsonBodyError,
};
pub(crate) use length::declared_content_length;

use axum::response::Response;
use serde_json::Value;

/// A JSON body that was read and parsed, or the refusal response the
/// caller must return (`JsonBodyResult`, `read-json.ts:7`).
pub type JsonBodyResult = Result<Value, Response>;

#[cfg(test)]
mod tests;
