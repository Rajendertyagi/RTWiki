use super::{LogContext, LogLevel};
use serde_json::{Map, Value};
use std::io::Write;

pub(crate) fn timestamp_now() -> String {
  // TypeScript `new Date().toISOString()` shape: millisecond precision, Z.
  chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string()
}

pub(super) fn render_line(level: LogLevel, message: &str, context: LogContext<'_>) -> String {
  let mut object = Map::new();
  object.insert("timestamp".to_string(), Value::String(timestamp_now()));
  object.insert(
    "level".to_string(),
    Value::String(level.as_str().to_string()),
  );
  object.insert("message".to_string(), Value::String(message.to_string()));
  for (key, value) in context {
    object.insert((*key).to_string(), value.clone());
  }
  Value::Object(object).to_string()
}
/// Terminal writes ignore errors: `println!`/`eprintln!` panic on a
/// broken pipe, and logging must never crash the caller.
pub(super) fn print_line(line: &str) {
  let mut out = std::io::stdout().lock();
  let _ = writeln!(out, "{line}");
}

pub(super) fn eprint_line(line: &str) {
  let mut out = std::io::stderr().lock();
  let _ = writeln!(out, "{line}");
}
