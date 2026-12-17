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
