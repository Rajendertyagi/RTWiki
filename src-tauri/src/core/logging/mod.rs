//! Structured JSONL logger with bounded rotation and path redaction.
//!
//! Port of `src/server/logging/{index,rotating-sink,sanitize-path}.ts`:
//!
//! - One JSON object per line: `{timestamp, level, message, ...context}`.
//! - Synchronous append; nothing is buffered, so records survive abrupt
//!   termination. Every line is also mirrored to the terminal.
//! - Bounded rotation: current file plus at most `max_rotated_files`
//!   rotated files, named exactly as the TypeScript sink names them
//!   (`rtwiki.log` → `rtwiki.1.log` … `rtwiki.N.log`; `.jsonl` likewise).
//! - Filesystem failures degrade to a single safe terminal warning naming
//!   only the failed operation; logging never crashes the caller.
//! - [`sanitize_path_for_log`] replaces identifying path prefixes
//!   (user profile, temp dir, repo root, exe dir) longest-match first,
//!   case-insensitively, exactly as `sanitize-path.ts` does. Callers pass
//!   paths through it before logging them; the logger itself does not
//!   rewrite message/context strings (matching the TypeScript contract).
//!
//! Deviation note: JSON key order in a line follows `serde_json`'s map
//! ordering rather than TypeScript insertion order. JSON object key order
//! is not semantic, and no consumer depends on it.

mod format;
mod loggers;
mod redaction;
mod rotating;

pub use loggers::{ConsoleLogger, FileLogger, NullLogger};
pub use redaction::{
  event_context, redact_paths_in_text, sanitize_path_for_log, PathRedactionContext,
};
pub use rotating::{rotated_path_for, RotatingJsonlSink};

/// The TypeScript `new Date().toISOString()` shape (`…Z`, millisecond
/// precision), shared with the shell logger so both logs use one stamp format.
pub(crate) use format::timestamp_now as iso_timestamp_now;

#[cfg(test)]
mod tests;

use crate::core::config::{LOG_MAX_BYTES, LOG_MAX_ROTATED_FILES};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

/// Log levels, mirroring the TypeScript `LogLevel` union.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
  Info,
  Warn,
  Error,
}

impl LogLevel {
  pub fn as_str(self) -> &'static str {
    match self {
      LogLevel::Info => "info",
      LogLevel::Warn => "warn",
      LogLevel::Error => "error",
    }
  }
}

/// Structured context attached to a log line. Keys are spread into the
/// JSON object after `timestamp`/`level`/`message`, as in TypeScript.
pub type LogContext<'a> = &'a [(&'a str, Value)];

/// The logger contract used across the backend. `FileLogger` and
/// `ConsoleLogger` both satisfy it, so dependencies are injected
/// explicitly instead of imported from a module-level singleton.
pub trait Logger: Send + Sync {
  fn info(&self, message: &str, context: LogContext<'_>);
  fn warn(&self, message: &str, context: LogContext<'_>);
  fn error(&self, message: &str, context: LogContext<'_>);

  /// Convenience for a context-free line.
  fn info_msg(&self, message: &str) {
    self.info(message, &[]);
  }
  fn warn_msg(&self, message: &str) {
    self.warn(message, &[]);
  }
  fn error_msg(&self, message: &str) {
    self.error(message, &[]);
  }

  /// Writes are synchronous, so there is nothing buffered to flush.
  fn flush(&self) {}
  /// Idempotent. After close, further events are dropped silently
  /// (file logger); the console logger ignores close.
  fn close(&self) {}
}

/// Shared, injectable logger handle.
pub type SharedLogger = Arc<dyn Logger>;

/// Options for [`FileLogger`], mirroring `LoggerOptions`.
#[derive(Debug, Clone, Copy)]
pub struct LoggerOptions {
  pub max_bytes: u64,
  pub max_rotated_files: usize,
}

impl Default for LoggerOptions {
  fn default() -> Self {
    Self {
      max_bytes: LOG_MAX_BYTES,
      max_rotated_files: LOG_MAX_ROTATED_FILES,
    }
  }
}
/// Port of `createLogger(logPath, options?)`.
pub fn create_logger(log_path: PathBuf, options: LoggerOptions) -> SharedLogger {
  Arc::new(FileLogger::new(log_path, options))
}

/// Port of `createConsoleLogger()`.
pub fn create_console_logger() -> SharedLogger {
  Arc::new(ConsoleLogger)
}
