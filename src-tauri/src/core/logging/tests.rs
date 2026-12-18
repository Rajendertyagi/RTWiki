use super::*;
use serde_json::json;
use std::path::{Path, PathBuf};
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

#[test]
fn file_logger_console_mirror_is_opt_in() {
  let root = temp_root("mirror");
  let logger = FileLogger::new(root.join("rtwiki.log"), LoggerOptions::default());
  assert!(
    !logger.mirror_to_console,
    "the GUI build has no console to mirror to"
  );
  let mirrored =
    FileLogger::with_console_mirror(root.join("mirror.log"), LoggerOptions::default(), true);
  assert!(mirrored.mirror_to_console);
  let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn file_logger_close_releases_the_file_handle() {
  let root = temp_root("logger-close");
  let path = root.join("rtwiki.log");
  let logger = std::sync::Arc::new(FileLogger::new(path.clone(), LoggerOptions::default()));
  let clone = logger.clone();
  logger.info("before close", &[("event", json!("test"))]);
  logger.close();
  clone.info("after close", &[("event", json!("test"))]);
  // Windows: an open handle blocks the rename; close() must release it even
  // while another Arc clone of the logger is alive.
  std::fs::rename(&path, root.join("moved.log")).expect("the handle was released");
  let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rotation_uses_the_tracked_size() {
  let root = temp_root("sink-size");
  let log_path = root.join("rtwiki.log");
  let sink = RotatingJsonlSink::new(
    log_path.clone(),
    LoggerOptions {
      max_bytes: 60,
      max_rotated_files: 2,
    },
  );
  // 20-byte lines plus the newline are 21 bytes each: two fit (42), the third
  // crosses 60 only if the size is tracked rather than re-stat'ed stale.
  assert!(sink.append_line(&"a".repeat(20)));
  assert!(sink.append_line(&"b".repeat(20)));
  assert!(!rotated_path_for(&log_path, 1).exists());
  assert!(sink.append_line(&"c".repeat(20)));
  assert!(
    rotated_path_for(&log_path, 1).exists(),
    "rotation happened at the tracked bound"
  );
  let current = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
  assert_eq!(
    current, 21,
    "the tracked size matches the file after rotation"
  );
  let rotated = std::fs::metadata(rotated_path_for(&log_path, 1))
    .map(|m| m.len())
    .unwrap_or(0);
  assert_eq!(rotated, 42, "the rotated file holds the two earlier lines");
  let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sanitize_is_stable_across_repeated_calls() {
  let ctx = PathRedactionContext {
    repo_root: Some(PathBuf::from("C:/work/rtwiki")),
    exe_dir: None,
  };
  let first = sanitize_path_for_log("C:\\work\\rtwiki\\logs\\a.log", &ctx);
  assert_eq!(first, "<repo>/logs/a.log");
  for _ in 0..5 {
    assert_eq!(
      sanitize_path_for_log("C:\\work\\rtwiki\\logs\\a.log", &ctx),
      first
    );
  }
}

#[test]
fn sanitize_respects_directory_boundaries() {
  let ctx = PathRedactionContext {
    repo_root: Some(PathBuf::from("D:/work/notes")),
    exe_dir: None,
  };
  // A sibling whose name merely starts with the prefix is not rewritten.
  assert_eq!(
    sanitize_path_for_log("D:/work/notes-old/wiki.db", &ctx),
    "D:/work/notes-old/wiki.db"
  );
  // The exact directory and its children are redacted, in both separator forms.
  assert_eq!(
    sanitize_path_for_log("D:\\work\\notes\\wiki.db", &ctx),
    "<repo>/wiki.db"
  );
  assert_eq!(sanitize_path_for_log("d:/WORK/NOTES", &ctx), "<repo>");
}

#[test]
fn redact_paths_in_text_handles_embedded_paths_and_boundaries() {
  let ctx = PathRedactionContext {
    repo_root: Some(PathBuf::from("D:/work/notes")),
    exe_dir: Some(PathBuf::from("D:/work/app")),
  };
  // Paths mid-sentence, in both separator forms, case-insensitively.
  assert_eq!(
    redact_paths_in_text("failed to open D:\\work\\notes\\data\\wiki.db", &ctx),
    "failed to open <repo>\\data\\wiki.db"
  );
  assert_eq!(
    redact_paths_in_text("failed to open d:/WORK/NOTES/data/wiki.db", &ctx),
    "failed to open <repo>/data/wiki.db"
  );
  // Sibling directories sharing the prefix are not corrupted.
  assert_eq!(
    redact_paths_in_text("see D:/work/notes-old/x and D:/work/app2/y", &ctx),
    "see D:/work/notes-old/x and D:/work/app2/y"
  );
  assert_eq!(redact_paths_in_text("no paths here", &ctx), "no paths here");
  // A sentence period ends the path; a dot continuing the name does not.
  assert_eq!(
    redact_paths_in_text("opened D:/work/notes.", &ctx),
    "opened <repo>."
  );
  assert_eq!(
    redact_paths_in_text("kept D:/work/notes.old", &ctx),
    "kept D:/work/notes.old"
  );
}

#[test]
fn sanitize_matches_non_ascii_prefix_case_insensitively() {
  // A Windows profile can contain non-ASCII characters; redaction must still
  // match them case-insensitively (the fold is Unicode-aware, allocation-free).
  let ctx = PathRedactionContext {
    repo_root: Some(PathBuf::from("C:/Work/Ätzend")),
    exe_dir: None,
  };
  assert_eq!(
    sanitize_path_for_log("c:/work/ätzend/data/rtwiki.sqlite", &ctx),
    "<repo>/data/rtwiki.sqlite"
  );
}

#[test]
fn sink_keeps_appending_after_rotation_reopens_the_file() {
  let root = temp_root("sink-reopen");
  let log_path = root.join("rtwiki.log");
  let sink = RotatingJsonlSink::new(
    log_path.clone(),
    LoggerOptions {
      max_bytes: 80,
      max_rotated_files: 1,
    },
  );
  for i in 0..10 {
    assert!(sink.append_line(&format!("line {i} padded to force rotation quickly")));
  }
  assert!(root.join("rtwiki.1.log").exists());
  assert!(
    std::fs::metadata(&log_path)
      .expect("current log exists")
      .len()
      > 0
  );
  let _ = std::fs::remove_dir_all(&root);
}
