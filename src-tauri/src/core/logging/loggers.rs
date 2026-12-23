use super::format::{print_line, render_line};
use super::rotating::RotatingJsonlSink;
use super::{LogContext, LogLevel, Logger, LoggerOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------------------
// FileLogger / ConsoleLogger — port of `logging/index.ts`
// ---------------------------------------------------------------------------

/// Structured logger appending one JSON object per line to a file. The
/// terminal mirror is opt-in (`with_console_mirror`): the GUI build has no
/// console, so the default logger writes only the file.
pub struct FileLogger {
  sink: RotatingJsonlSink,
  closed: AtomicBool,
  pub(super) mirror_to_console: bool,
}

impl FileLogger {
  pub fn new(log_path: PathBuf, options: LoggerOptions) -> Self {
    Self::with_console_mirror(log_path, options, false)
  }

  /// `mirror_to_console` re-enables the terminal mirror for console/debug
  /// contexts (tests, development). It never affects the file output.
  pub fn with_console_mirror(
    log_path: PathBuf,
    options: LoggerOptions,
    mirror_to_console: bool,
  ) -> Self {
    Self {
      sink: RotatingJsonlSink::new(log_path, options),
      closed: AtomicBool::new(false),
      mirror_to_console,
    }
  }

  fn write(&self, level: LogLevel, message: &str, context: LogContext<'_>) {
    if self.closed.load(Ordering::SeqCst) {
      return;
    }
    let line = render_line(level, message, context);
    if self.mirror_to_console {
      print_line(&line);
    }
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
    // Release the file handle now, not when the last `Arc<dyn Logger>`
    // clone drops: on Windows an open handle blocks renames and deletes.
    self.sink.close();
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

/// Discards every event. For contexts that require a logger but must stay
/// silent, such as generating the reference schema in memory.
#[derive(Debug, Default)]
pub struct NullLogger;

impl Logger for NullLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}
