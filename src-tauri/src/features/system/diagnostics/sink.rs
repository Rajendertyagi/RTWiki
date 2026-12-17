//! Debug-event sink — port of the `DebugEventSink` interface
//! (`routes/client-debug-events.ts:15-17`) and its production wiring
//! (`bootstrap.ts:460-468`).

use crate::core::logging::{LoggerOptions, RotatingJsonlSink};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

/// Where validated debug events are persisted. Production uses the
/// rotating JSONL file sink; tests inject in-memory collectors.
pub trait DebugEventSink: Send + Sync {
  fn append(&self, event: &Value);
}

/// Shared debug-event sink handle held by `AppState`.
pub type SharedDebugEventSink = Arc<dyn DebugEventSink>;

/// The production sink: one JSON line per event appended to
/// `logs/rtwiki-debug.jsonl` through the bounded rotating sink
/// (`RotatingJsonlSink`, `bootstrap.ts:460-463`).
pub struct RotatingDebugEventSink {
  sink: RotatingJsonlSink,
}

impl RotatingDebugEventSink {
  pub fn new(file_path: PathBuf, options: LoggerOptions) -> Self {
    Self {
      sink: RotatingJsonlSink::new(file_path, options),
    }
  }
}

impl DebugEventSink for RotatingDebugEventSink {
  fn append(&self, event: &Value) {
    // `JSON.stringify(event)` in Bun; a serialization failure here is
    // impossible for a validated JSON value, and the sink itself
    // degrades to a terminal warning on filesystem failure.
    let _ = self.sink.append_line(&event.to_string());
  }
}
