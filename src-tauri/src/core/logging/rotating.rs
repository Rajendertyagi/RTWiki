use super::format::eprint_line;
use super::LoggerOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// RotatingJsonlSink — port of `rotating-sink.ts`
// ---------------------------------------------------------------------------

struct RotatingInner {
  enabled: bool,
  warning_emitted: bool,
  /// The open append handle, held across writes. Unbuffered, so an abrupt
  /// termination still loses nothing already written; closed only around
  /// rotation (Windows cannot rename an open file).
  file: Option<std::fs::File>,
  /// Bytes in the current file, tracked while the handle is held so the size
  /// check costs no syscall per line. Resynchronised from the file whenever a
  /// handle is opened.
  current_size: u64,
  /// Set by [`RotatingJsonlSink::close`]: no further writes, and no reopening.
  closed: bool,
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
        file: None,
        current_size: 0,
        closed: false,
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
      let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&self.file_path)?;
      let size = file.metadata().map(|m| m.len()).unwrap_or(0);
      if let Ok(mut inner) = self.inner.lock() {
        inner.file = Some(file);
        inner.current_size = size;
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
    if !inner.enabled || inner.closed {
      return false;
    }
    let incoming = line.len() as u64 + 1;
    self.rotate_if_needed(incoming, &mut inner);
    if inner.file.is_none() {
      match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&self.file_path)
      {
        Ok(file) => {
          inner.current_size = file.metadata().map(|m| m.len()).unwrap_or(0);
          inner.file = Some(file);
        }
        Err(_) => {
          inner.disable("open log file");
          return false;
        }
      }
    }
    let Some(file) = inner.file.as_mut() else {
      return false;
    };
    // Two unbuffered writes keep the line intact under the sink lock without
    // allocating a combined string.
    match file
      .write_all(line.as_bytes())
      .and_then(|_| file.write_all(b"\n"))
    {
      Ok(()) => {
        inner.current_size += incoming;
        true
      }
      Err(_) => {
        inner.file = None;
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
    if inner.current_size + incoming_bytes <= self.max_bytes {
      return;
    }
    // Windows cannot rename an open file: drop the cached handle around the
    // rotation; the next append reopens (or recreates) the file.
    inner.file = None;
    inner.current_size = 0;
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
    if std::fs::rename(&self.file_path, self.rotated_path(1)).is_err() && !inner.warning_emitted {
      inner.warning_emitted = true;
      eprint_line("RTWiki logging warning: could not rotate log file; continuing to append");
    }
  }

  /// Same naming as `rotating-sink.ts`: `rtwiki.log` → `rtwiki.1.log`,
  /// `rtwiki-debug.jsonl` → `rtwiki-debug.1.jsonl`.
  fn rotated_path(&self, index: usize) -> PathBuf {
    rotated_path_for(&self.file_path, index)
  }

  /// Releases the open file handle and refuses further appends. On Windows an
  /// open handle blocks renaming or deleting the log file, so a caller that
  /// is finished with the sink (the `FileLogger` after `close`) must call
  /// this rather than wait for every clone to drop.
  pub fn close(&self) {
    if let Ok(mut inner) = self.inner.lock() {
      inner.closed = true;
      inner.file = None;
    }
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
