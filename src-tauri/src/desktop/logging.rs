use crate::core::logging::{
  iso_timestamp_now, redact_paths_in_text, rotated_path_for, PathRedactionContext,
};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// Bounds for the shell's own log file (S3): a portable app must not slowly fill
// the drive. Mirrors SHELL_LOG_MAX_BYTES / SHELL_LOG_MAX_ROTATED_FILES in shared
// constants (Rust cannot import TypeScript, so these are mirrored deliberately).
const SHELL_LOG_MAX_BYTES: u64 = 512 * 1024;
const SHELL_LOG_MAX_ROTATED_FILES: usize = 3;
const SHELL_LOG_FILENAME: &str = "rtwiki-shell.log";

/// All shell-log state under one mutex: where it writes, how to redact, the
/// held handle, and the size tracked while it is held.
struct ShellLogInner {
  dir: Option<PathBuf>,
  context: Option<PathRedactionContext>,
  size: u64,
  /// Open append handle, held across writes (unbuffered, so an abrupt
  /// termination still keeps everything written). Closed only around
  /// rotation, because Windows cannot rename an open file.
  file: Option<std::fs::File>,
}

/// A tiny file logger built on the `log` crate facade. One line per event to
/// `logs/rtwiki-shell.log`, JSONL-free plain text, with bounded rotation and
/// the same ISO-8601 stamp, rotation naming and path redaction as
/// `core::logging` so the two logs stay consistent.
struct ShellLogger {
  inner: Mutex<ShellLogInner>,
}

/// Static logger instance: `log::set_logger` needs a `'static` reference, and
/// this avoids enabling the `alloc` feature of the `log` crate (no new deps).
static SHELL_LOGGER: ShellLogger = ShellLogger {
  inner: Mutex::new(ShellLogInner {
    dir: None,
    context: None,
    size: 0,
    file: None,
  }),
};

/// Shifts `rtwiki-shell.N.log` upward and the current file to `.1.log`, using
/// the shared TypeScript-compatible naming (`rotated_path_for`).
fn rotate_shell_logs(base: &Path) {
  // Mirror `RotatingJsonlSink::rotate_if_needed`: drop the oldest first so the
  // bound holds, and abort the shift on a failed rename rather than overwriting.
  let oldest = rotated_path_for(base, SHELL_LOG_MAX_ROTATED_FILES);
  if oldest.exists() {
    let _ = std::fs::remove_file(&oldest);
  }
  for index in (1..SHELL_LOG_MAX_ROTATED_FILES).rev() {
    let from = rotated_path_for(base, index);
    if !from.exists() {
      continue;
    }
    if std::fs::rename(&from, rotated_path_for(base, index + 1)).is_err() {
      return;
    }
  }
  let first = rotated_path_for(base, 1);
  if base.exists() {
    let _ = std::fs::rename(base, &first);
  }
}

impl log::Log for ShellLogger {
  fn enabled(&self, metadata: &log::Metadata) -> bool {
    metadata.level() <= log::Level::Info
  }

  fn log(&self, record: &log::Record) {
    if !self.enabled(record.metadata()) {
      return;
    }
    // A panic elsewhere must not silence the shell log forever: recover the
    // poisoned lock instead of dropping the record.
    let mut inner = self
      .inner
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(dir) = inner.dir.clone() else {
      return;
    };
    let path = dir.join(SHELL_LOG_FILENAME);
    // Paths appear mid-sentence in shell messages, so redact by substring with
    // directory boundaries, not only as a whole-path prefix.
    let message = match inner.context.as_ref() {
      Some(context) => redact_paths_in_text(&record.args().to_string(), context),
      None => record.args().to_string(),
    };
    let line = format!("{} [{}] {}\n", iso_timestamp_now(), record.level(), message);
    // The size is tracked under this lock, so the file is only touched (and
    // closed) when rotation is actually due.
    if inner.size + line.len() as u64 > SHELL_LOG_MAX_BYTES {
      inner.file = None;
      rotate_shell_logs(&path);
      inner.size = 0;
    }
    if inner.file.is_none() {
      inner.file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
      if inner.file.is_some() {
        inner.size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
      }
    }
    if let Some(file) = inner.file.as_mut() {
      if file.write_all(line.as_bytes()).is_ok() {
        inner.size += line.len() as u64;
      }
    }
  }

  fn flush(&self) {
    let mut inner = self
      .inner
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(file) = inner.file.as_mut() {
      let _ = file.flush();
    }
  }
}

/// Installs the shell logger. Called once at the start of main, before any
/// plugin or setup work, so every bootstrap and graceful shutdown step is
/// recorded. `log_dir` is the executable-relative `logs/` directory.
pub(crate) fn init_shell_logger(log_dir: &Path) {
  let _ = std::fs::create_dir_all(log_dir);
  let path = log_dir.join(SHELL_LOG_FILENAME);
  // Read the existing size once; from here on it is tracked under the write
  // lock, so `log()` never stats the file.
  let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
  let file = OpenOptions::new()
    .create(true)
    .append(true)
    .open(&path)
    .ok();
  let context = PathRedactionContext {
    repo_root: None,
    exe_dir: log_dir.parent().map(Path::to_path_buf),
  };
  if let Ok(mut inner) = SHELL_LOGGER.inner.lock() {
    inner.dir = Some(log_dir.to_path_buf());
    inner.context = Some(context);
    inner.size = size;
    inner.file = file;
  }
  if log::set_logger(&SHELL_LOGGER).is_ok() {
    log::set_max_level(log::LevelFilter::Info);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The global logger is process state; these tests must not interleave.
  static TEST_LOCK: Mutex<()> = Mutex::new(());

  fn emit(message: &str) {
    log::Log::log(
      &SHELL_LOGGER,
      &log::Record::builder()
        .args(format_args!("{message}"))
        .level(log::Level::Info)
        .target("shell-test")
        .build(),
    );
  }

  fn test_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
      "rtwiki-shell-log-{label}-{}-{:?}",
      std::process::id(),
      std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    root
  }

  #[test]
  fn shell_logger_rotates_with_a_held_handle() {
    let _serial = TEST_LOCK
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = test_root("rotate");
    let dir = root.join("logs");
    init_shell_logger(&dir);
    // Enough lines to cross the 512 KiB bound at least once.
    let line = "x".repeat(1024);
    for _ in 0..600 {
      emit(&line);
    }
    let base = dir.join(SHELL_LOG_FILENAME);
    assert!(base.exists());
    assert!(
      rotated_path_for(&base, 1).exists(),
      "the held handle was closed around rotation"
    );
    assert!(
      !rotated_path_for(&base, 4).exists(),
      "rotation retention is bounded"
    );
    let _ = std::fs::remove_dir_all(&root);
  }

  #[test]
  fn shell_logger_uses_iso_timestamps_and_redacts_embedded_paths() {
    let _serial = TEST_LOCK
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = test_root("format");
    let dir = root.join("logs");
    init_shell_logger(&dir);
    let sensitive = root.join("data").join("wiki.db");
    emit(&format!("failed to open {}", sensitive.display()));
    // A sibling directory that merely shares the prefix must survive intact.
    emit(&format!("sibling {}-old\\wiki.db", root.display()));

    let text = std::fs::read_to_string(dir.join(SHELL_LOG_FILENAME)).expect("read shell log");
    assert!(
      text.contains("<exe-dir>\\data\\wiki.db") || text.contains("<exe-dir>/data/wiki.db"),
      "embedded path redacted: {text}"
    );
    assert!(
      text.contains("-old\\wiki.db") && !text.contains("old\\wiki.db\" "),
      "sibling prefix not corrupted: {text}"
    );
    let stamp = text.split(' ').next().expect("stamp");
    chrono::DateTime::parse_from_rfc3339(stamp).expect("ISO-8601 UTC stamp");
    let _ = std::fs::remove_dir_all(&root);
  }

  /// A panic while the log lock is held must not silence the shell log.
  /// A local logger is used on purpose: the global one is shared process
  /// state, and poisoning it would leak into the other tests.
  #[test]
  fn a_poisoned_shell_logger_still_logs_and_flushes() {
    let root = test_root("poison");
    let dir = root.join("logs");
    std::fs::create_dir_all(&dir).expect("log dir");
    let logger = ShellLogger {
      inner: Mutex::new(ShellLogInner {
        dir: Some(dir.clone()),
        context: None,
        size: 0,
        file: None,
      }),
    };
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _guard = logger.inner.lock().expect("fresh lock");
      panic!("poison the shell logger");
    }));
    assert!(poisoned.is_err());
    assert!(
      logger.inner.is_poisoned(),
      "the lock must actually be poisoned"
    );

    log::Log::log(
      &logger,
      &log::Record::builder()
        .args(format_args!("logged after poisoning"))
        .level(log::Level::Info)
        .target("shell-test")
        .build(),
    );
    log::Log::flush(&logger);

    let text = std::fs::read_to_string(dir.join(SHELL_LOG_FILENAME)).expect("read shell log");
    assert!(text.contains("logged after poisoning"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
  }
}
