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

use crate::core::config::{LOG_MAX_BYTES, LOG_MAX_ROTATED_FILES};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

fn timestamp_now() -> String {
  // TypeScript `new Date().toISOString()` shape: millisecond precision, Z.
  chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn render_line(level: LogLevel, message: &str, context: LogContext<'_>) -> String {
  let mut object = Map::new();
  object.insert("timestamp".to_string(), Value::String(timestamp_now()));
  object.insert("level".to_string(), Value::String(level.as_str().to_string()));
  object.insert("message".to_string(), Value::String(message.to_string()));
  for (key, value) in context {
    object.insert((*key).to_string(), value.clone());
  }
  Value::Object(object).to_string()
}

// ---------------------------------------------------------------------------
// RotatingJsonlSink — port of `rotating-sink.ts`
// ---------------------------------------------------------------------------

struct RotatingInner {
  enabled: bool,
  warning_emitted: bool,
}

/// Terminal writes ignore errors: `println!`/`eprintln!` panic on a
/// broken pipe, and logging must never crash the caller.
fn print_line(line: &str) {
  let mut out = std::io::stdout().lock();
  let _ = writeln!(out, "{line}");
}

fn eprint_line(line: &str) {
  let mut out = std::io::stderr().lock();
  let _ = writeln!(out, "{line}");
}

impl RotatingInner {
  fn disable(&mut self, operation: &str) {
    self.enabled = false;
    if !self.warning_emitted {
      self.warning_emitted = true;
      eprint_line(&format!(
        "RTWiki logging warning: could not {operation}; file logging is disabled for this session"
      ));
    }
  }
}

/// Bounded rotating JSONL file sink. The directory and file are created
/// eagerly so the log exists from startup, not after the first append.
pub struct RotatingJsonlSink {
  file_path: PathBuf,
  max_bytes: u64,
  max_rotated_files: usize,
  inner: Mutex<RotatingInner>,
}

impl RotatingJsonlSink {
  pub fn new(file_path: PathBuf, options: LoggerOptions) -> Self {
    let sink = Self {
      file_path,
      max_bytes: options.max_bytes,
      max_rotated_files: options.max_rotated_files,
      inner: Mutex::new(RotatingInner {
        enabled: true,
        warning_emitted: false,
      }),
    };
    sink.initialize_file();
    sink
  }

  fn initialize_file(&self) {
    let result = (|| -> std::io::Result<()> {
      if let Some(dir) = self.file_path.parent() {
        if !dir.as_os_str().is_empty() && !dir.exists() {
          std::fs::create_dir_all(dir)?;
        }
      }
      if !self.file_path.exists() {
        std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&self.file_path)?;
      }
      Ok(())
    })();
    if result.is_err() {
      if let Ok(mut inner) = self.inner.lock() {
        inner.disable("open log file");
      }
    }
  }

  /// Appends one pre-serialized line (newline added here). Returns false
  /// when the sink is disabled; callers treat that as "file logging off".
  pub fn append_line(&self, line: &str) -> bool {
    let mut inner = match self.inner.lock() {
      Ok(guard) => guard,
      Err(_) => return false,
    };
    if !inner.enabled {
      return false;
    }
    let incoming = line.len() as u64 + 1;
    self.rotate_if_needed(incoming, &mut inner);
    match std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&self.file_path)
      .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
    {
      Ok(()) => true,
      Err(_) => {
        inner.disable("append to log file");
        false
      }
    }
  }

  /// Shifts `<name>.N.ext` → `<name>.N+1.ext` (deleting the oldest) and
  /// moves the current file to `<name>.1.ext` when the size threshold
  /// would be exceeded. A failed shift aborts rotation (appending
  /// continues); a failed final rename warns once.
  fn rotate_if_needed(&self, incoming_bytes: u64, inner: &mut RotatingInner) {
    let size = match std::fs::metadata(&self.file_path) {
      Ok(meta) => meta.len(),
      Err(_) => return,
    };
    if size + incoming_bytes <= self.max_bytes {
      return;
    }
    if self.max_rotated_files == 0 {
      // No rotated files retained: drop the current file so the bound holds.
      let _ = std::fs::remove_file(&self.file_path);
      return;
    }
    let oldest = self.rotated_path(self.max_rotated_files);
    if oldest.exists() {
      let _ = std::fs::remove_file(&oldest);
    }
    for index in (1..self.max_rotated_files).rev() {
      let from = self.rotated_path(index);
      if !from.exists() {
        continue;
      }
      if std::fs::rename(&from, self.rotated_path(index + 1)).is_err() {
        return;
      }
    }
    if std::fs::rename(&self.file_path, self.rotated_path(1)).is_err()
      && !inner.warning_emitted
    {
      inner.warning_emitted = true;
      eprint_line("RTWiki logging warning: could not rotate log file; continuing to append");
    }
  }

  /// Same naming as `rotating-sink.ts`: `rtwiki.log` → `rtwiki.1.log`,
  /// `rtwiki-debug.jsonl` → `rtwiki-debug.1.jsonl`.
  fn rotated_path(&self, index: usize) -> PathBuf {
    rotated_path_for(&self.file_path, index)
  }
}

/// Rotated-file naming shared with the TypeScript sink.
pub fn rotated_path_for(file_path: &Path, index: usize) -> PathBuf {
  let name = file_path
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  let rotated_name = if let Some(stem) = name.strip_suffix(".log") {
    format!("{stem}.{index}.log")
  } else if let Some(stem) = name.strip_suffix(".jsonl") {
    format!("{stem}.{index}.jsonl")
  } else {
    // The TypeScript regex leaves other names unchanged; appending the
    // index keeps rotation bounded for any other log filename instead of
    // renaming the file onto itself.
    format!("{name}.{index}")
  };
  match file_path.parent() {
    Some(parent) if !parent.as_os_str().is_empty() => parent.join(rotated_name),
    _ => PathBuf::from(rotated_name),
  }
}

// ---------------------------------------------------------------------------
// FileLogger / ConsoleLogger — port of `logging/index.ts`
// ---------------------------------------------------------------------------

/// Structured logger appending one JSON object per line to a file and
/// mirroring every line to the terminal.
pub struct FileLogger {
  sink: RotatingJsonlSink,
  closed: AtomicBool,
}

impl FileLogger {
  pub fn new(log_path: PathBuf, options: LoggerOptions) -> Self {
    Self {
      sink: RotatingJsonlSink::new(log_path, options),
      closed: AtomicBool::new(false),
    }
  }

  fn write(&self, level: LogLevel, message: &str, context: LogContext<'_>) {
    if self.closed.load(Ordering::SeqCst) {
      return;
    }
    let line = render_line(level, message, context);
    print_line(&line);
    let _ = self.sink.append_line(&line);
  }
}

impl Logger for FileLogger {
  fn info(&self, message: &str, context: LogContext<'_>) {
    self.write(LogLevel::Info, message, context);
  }
  fn warn(&self, message: &str, context: LogContext<'_>) {
    self.write(LogLevel::Warn, message, context);
  }
  fn error(&self, message: &str, context: LogContext<'_>) {
    self.write(LogLevel::Error, message, context);
  }
  fn close(&self) {
    self.closed.store(true, Ordering::SeqCst);
  }
}

/// Terminal-only logger for contexts that must not touch the filesystem
/// (module defaults, tests, degraded environments).
#[derive(Debug, Default)]
pub struct ConsoleLogger;

impl ConsoleLogger {
  fn print(&self, level: LogLevel, message: &str, context: LogContext<'_>) {
    print_line(&render_line(level, message, context));
  }
}

impl Logger for ConsoleLogger {
  fn info(&self, message: &str, context: LogContext<'_>) {
    self.print(LogLevel::Info, message, context);
  }
  fn warn(&self, message: &str, context: LogContext<'_>) {
    self.print(LogLevel::Warn, message, context);
  }
  fn error(&self, message: &str, context: LogContext<'_>) {
    self.print(LogLevel::Error, message, context);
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

// ---------------------------------------------------------------------------
// Path redaction — port of `sanitize-path.ts`
// ---------------------------------------------------------------------------

/// Prefixes replaced before a path reaches a log line.
#[derive(Debug, Clone, Default)]
pub struct PathRedactionContext {
  /// Repository root in development; replaced with `<repo>`.
  pub repo_root: Option<PathBuf>,
  /// Directory containing the executable; replaced with `<exe-dir>`.
  pub exe_dir: Option<PathBuf>,
}

fn user_profile_dir() -> PathBuf {
  // `homedir()` in Node. USERPROFILE is the Windows source; HOME elsewhere.
  std::env::var_os("USERPROFILE")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    .unwrap_or_default()
}

fn normalize_prefix(path: &Path) -> String {
  let mut normalized = path.to_string_lossy().replace('\\', "/");
  while normalized.len() > 1 && normalized.ends_with('/') {
    normalized.pop();
  }
  normalized
}

/// Renders a filesystem path for a log line without leaking identifying
/// prefixes. Sensitive roots are replaced, longest match first:
///
/// - user profile → `%USERPROFILE%`
/// - temp dir → `%TEMP%`
/// - repository → `<repo>`
/// - executable dir → `<exe-dir>`
///
/// Matching is case-insensitive (Windows paths), as in `sanitize-path.ts`.
pub fn sanitize_path_for_log(path: &str, context: &PathRedactionContext) -> String {
  if path.is_empty() {
    return path.to_string();
  }
  let normalized = path.replace('\\', "/");
  let mut rules: Vec<(String, &'static str)> = vec![
    (normalize_prefix(&user_profile_dir()), "%USERPROFILE%"),
    (normalize_prefix(&std::env::temp_dir()), "%TEMP%"),
  ];
  if let Some(repo) = &context.repo_root {
    rules.push((normalize_prefix(repo), "<repo>"));
  }
  if let Some(exe_dir) = &context.exe_dir {
    rules.push((normalize_prefix(exe_dir), "<exe-dir>"));
  }
  rules.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
  let lower_path = normalized.to_lowercase();
  for (prefix, label) in &rules {
    if prefix.is_empty() {
      continue;
    }
    let lower_prefix = prefix.to_lowercase();
    if lower_path == lower_prefix {
      return label.to_string();
    }
    if lower_path.starts_with(&lower_prefix) {
      return format!("{}{}", label, &normalized[prefix.len()..]);
    }
  }
  normalized
}

/// Convenience for the common `{event: "..."}` context shape used by the
/// database layer, keeping call sites one line long.
pub fn event_context(event: &str) -> Vec<(&str, Value)> {
  vec![("event", json!(event))]
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicU64, Ordering};

  static COUNTER: AtomicU64 = AtomicU64::new(0);

  fn temp_root(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .map(|d| d.as_nanos())
      .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
      "rtwiki-logging-test-{}-{}-{}-{}",
      label,
      std::process::id(),
      nanos,
      COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&path).expect("create temp root");
    path
  }

  #[test]
  fn rotated_naming_matches_typescript_sink() {
    assert_eq!(
      rotated_path_for(Path::new("logs/rtwiki.log"), 1),
      PathBuf::from("logs/rtwiki.1.log")
    );
    assert_eq!(
      rotated_path_for(Path::new("logs/rtwiki.log"), 3),
      PathBuf::from("logs/rtwiki.3.log")
    );
    assert_eq!(
      rotated_path_for(Path::new("logs/rtwiki-debug.jsonl"), 2),
      PathBuf::from("logs/rtwiki-debug.2.jsonl")
    );
  }

  #[test]
  fn sanitize_replaces_longest_prefix_first_case_insensitively() {
    let ctx = PathRedactionContext {
      repo_root: Some(PathBuf::from("C:/Users/Someone/project")),
      exe_dir: Some(PathBuf::from("C:/Apps/RTWiki")),
    };
    // Repo lives under the user profile: the longer <repo> prefix wins.
    assert_eq!(
      sanitize_path_for_log("c:\\users\\someone\\project\\data\\rtwiki.sqlite", &ctx),
      "<repo>/data/rtwiki.sqlite"
    );
    assert_eq!(
      sanitize_path_for_log("C:/Apps/RTWiki/logs/rtwiki.log", &ctx),
      "<exe-dir>/logs/rtwiki.log"
    );
    assert_eq!(
      sanitize_path_for_log("C:/Users/Someone/project", &ctx),
      "<repo>"
    );
    // Unrelated absolute paths are returned normalized, unchanged.
    assert_eq!(
      sanitize_path_for_log("D:\\elsewhere\\file.txt", &ctx),
      "D:/elsewhere/file.txt"
    );
    assert_eq!(sanitize_path_for_log("", &ctx), "");
  }

  #[test]
  fn file_logger_rotates_with_bounded_retention() {
    let root = temp_root("rotate");
    let log_path = root.join("logs").join("rtwiki.log");
    let logger = FileLogger::new(
      log_path.clone(),
      LoggerOptions {
        max_bytes: 300,
        max_rotated_files: 2,
      },
    );
    // The file exists eagerly, before the first event.
    assert!(log_path.exists(), "log file created eagerly");
    for i in 0..40 {
      logger.info(
        &format!("rotation probe message number {i} with some padding text"),
        &[("event", json!("test_rotation")), ("i", json!(i))],
      );
    }
    logger.close();
    // Current + at most 2 rotated files, named as the TS sink names them.
    assert!(log_path.exists());
    assert!(root.join("logs/rtwiki.1.log").exists());
    assert!(root.join("logs/rtwiki.2.log").exists());
    assert!(
      !root.join("logs/rtwiki.3.log").exists(),
      "retention is bounded at max_rotated_files"
    );
    let current = std::fs::read_to_string(&log_path).expect("read current log");
    assert!(current.contains("\"level\":\"info\""));
    assert!(current.contains("\"message\":"));
    let _ = std::fs::remove_dir_all(&root);
  }

  #[test]
  fn console_logger_never_touches_filesystem_and_close_is_safe() {
    let logger = ConsoleLogger;
    logger.info("hello", &[("event", json!("test"))]);
    logger.warn_msg("careful");
    logger.error_msg("broken");
    logger.flush();
    logger.close();
  }
}
