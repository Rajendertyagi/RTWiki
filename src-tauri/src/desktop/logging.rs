use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

// Bounds for the shell's own log file (S3): a portable app must not slowly fill
// the drive. Mirrors SHELL_LOG_MAX_BYTES / SHELL_LOG_MAX_ROTATED_FILES in shared
// constants (Rust cannot import TypeScript, so these are mirrored deliberately).
const SHELL_LOG_MAX_BYTES: u64 = 512 * 1024;
const SHELL_LOG_MAX_ROTATED_FILES: usize = 3;
const SHELL_LOG_FILENAME: &str = "rtwiki-shell.log";
/// A tiny file logger built on the existing `log` crate facade — no new
/// dependency. Writes one line per event to logs/rtwiki-shell.log with bounded
/// rotation so a long-running portable app cannot fill the drive.
struct ShellLogger {
  dir: Mutex<Option<PathBuf>>,
  current_size: Mutex<u64>,
  /// Open append handle, held across writes (unbuffered, so an abrupt
  /// termination still keeps everything written). Closed only around
  /// rotation, because Windows cannot rename an open file.
  file: Mutex<Option<std::fs::File>>,
}

/// Static logger instance: `log::set_logger` needs a `'static` reference, and
/// this avoids enabling the `alloc` feature of the `log` crate (no new deps).
static SHELL_LOGGER: ShellLogger = ShellLogger {
  dir: Mutex::new(None),
  current_size: Mutex::new(0),
  file: Mutex::new(None),
};

fn shell_log_timestamp() -> String {
  let secs = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or(0);
  // Compact UTC-ish stamp; precision to the second is enough for a step trail.
  format!("{}", secs)
}

fn rotate_shell_logs(dir: &Path) {
  let base = dir.join(SHELL_LOG_FILENAME);
  for i in (1..SHELL_LOG_MAX_ROTATED_FILES).rev() {
    let from = base.with_extension(format!("log.{}", i));
    let to = base.with_extension(format!("log.{}", i + 1));
    if from.exists() {
      let _ = std::fs::rename(&from, &to);
    }
  }
  let first = base.with_extension("log.1");
  if base.exists() {
    let _ = std::fs::rename(&base, &first);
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
    let Ok(dir_guard) = self.dir.lock() else {
      return;
    };
    let Some(dir) = dir_guard.as_ref() else {
      return;
    };
    let path = dir.join(SHELL_LOG_FILENAME);
    let line = format!(
      "{} [{}] {}\n",
      shell_log_timestamp(),
      record.level(),
      record.args()
    );
    let Ok(mut size) = self.current_size.lock() else {
      return;
    };
    // The size is tracked under this lock, so the file is only touched (and
    // closed) when rotation is actually due.
    if *size + line.len() as u64 > SHELL_LOG_MAX_BYTES {
      if let Ok(mut file) = self.file.lock() {
        *file = None;
      }
      rotate_shell_logs(dir);
      *size = 0;
    }
    if let Ok(mut file_guard) = self.file.lock() {
      if file_guard.is_none() {
        *file_guard = OpenOptions::new()
          .create(true)
          .append(true)
          .open(&path)
          .ok();
      }
      if let Some(file) = file_guard.as_mut() {
        if file.write_all(line.as_bytes()).is_ok() {
          *size += line.len() as u64;
        }
      }
    }
  }

  fn flush(&self) {}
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
  if let Ok(mut guard) = SHELL_LOGGER.dir.lock() {
    *guard = Some(log_dir.to_path_buf());
  }
  if let Ok(mut guard) = SHELL_LOGGER.current_size.lock() {
    *guard = size;
  }
  if let Ok(mut guard) = SHELL_LOGGER.file.lock() {
    *guard = OpenOptions::new()
      .create(true)
      .append(true)
      .open(&path)
      .ok();
  }
  if log::set_logger(&SHELL_LOGGER).is_ok() {
    log::set_max_level(log::LevelFilter::Info);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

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

  #[test]
  fn shell_logger_rotates_with_a_held_handle() {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-shell-log-test-{}-{:?}",
      std::process::id(),
      std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    init_shell_logger(&dir);
    // Enough lines to cross the 512 KiB bound at least once.
    let line = "x".repeat(1024);
    for _ in 0..600 {
      emit(&line);
    }
    assert!(dir.join(SHELL_LOG_FILENAME).exists());
    assert!(
      dir.join("rtwiki-shell.log.1").exists(),
      "the held handle was closed around rotation"
    );
    assert!(
      !dir.join("rtwiki-shell.log.4").exists(),
      "rotation retention is bounded"
    );
    let _ = std::fs::remove_dir_all(&dir);
  }
}
