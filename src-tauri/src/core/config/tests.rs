use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_root(label: &str) -> PathBuf {
  let nanos = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_nanos())
    .unwrap_or(0);
  let path = std::env::temp_dir().join(format!(
    "rtwiki-config-test-{}-{}-{}-{}",
    label,
    std::process::id(),
    nanos,
    COUNTER.fetch_add(1, Ordering::SeqCst)
  ));
  std::fs::create_dir_all(&path).expect("create temp root");
  path
}

#[test]
fn compiled_exe_resolves_beside_executable() {
  let paths =
    runtime_paths_for_exe_path(Path::new("C:/app/RTWiki.exe")).expect("compiled paths resolve");
  assert!(paths.compiled);
  assert_eq!(paths.exe_dir, PathBuf::from("C:/app"));
  assert_eq!(paths.data_dir, PathBuf::from("C:/app/data"));
  assert_eq!(
    paths.database_path,
    PathBuf::from("C:/app/data/rtwiki.sqlite")
  );
  assert_eq!(
    paths.attachments_dir,
    PathBuf::from("C:/app/data/attachments")
  );
  assert_eq!(paths.backups_dir, PathBuf::from("C:/app/data/backups"));
  assert_eq!(paths.log_dir, PathBuf::from("C:/app/logs"));
  assert_eq!(paths.log_path, PathBuf::from("C:/app/logs/rtwiki.log"));
  assert_eq!(paths.frontend_dist_dir, PathBuf::from("C:/app/web"));

  // The retired sidecar basename is no longer compiled mode (ADR-011): the
  // compiled-executable test must not keep recognising a binary that is no
  // longer shipped.
  assert!(!is_compiled_exe_basename("RTWikiServer.exe"));
  assert!(!is_compiled_exe_basename("RTWikiServer"));
}

#[test]
fn dev_fallback_walks_up_to_package_json_root() {
  let root = temp_root("dev");
  std::fs::write(root.join("package.json"), "{}").expect("write package.json");
  let nested = root.join("src-tauri").join("target").join("debug");
  std::fs::create_dir_all(&nested).expect("create nested dir");
  let exe = nested.join("rtwiki.exe"); // not a compiled basename
  let paths = runtime_paths_for_exe_path(&exe).expect("dev paths resolve");
  assert!(!paths.compiled);
  assert_eq!(paths.exe_dir, root);
  assert_eq!(
    paths.database_path,
    root.join("data").join(DATABASE_FILENAME)
  );
  assert_eq!(
    paths.frontend_dist_dir,
    root.join("build").join("web"),
    "dev frontend output is <repo>/build/web"
  );
  let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn create_config_defaults_match_shared_constants() {
  let cfg = create_config(Path::new("C:/app"), CreateConfigOverrides::default());
  assert_eq!(cfg.name, APP_NAME);
  assert_eq!(cfg.version, APP_VERSION);
  assert_eq!(cfg.host, DEFAULT_HOST);
  assert_eq!(cfg.port, DEFAULT_PORT);
  assert_eq!(cfg.database_filename, DATABASE_FILENAME);
  assert_eq!(cfg.attachment_dir, ATTACHMENTS_DIR);
  assert_eq!(cfg.backup_dir, BACKUPS_DIR);
  assert_eq!(cfg.log_filename, LOG_FILENAME);
  assert_eq!(cfg.frontend_dist_dir, PathBuf::from("C:/app/dist/web"));
  assert_eq!(cfg.data_dir, PathBuf::from("C:/app/data"));
  assert_eq!(cfg.log_dir, PathBuf::from("C:/app/logs"));
}

#[test]
fn normalize_path_resolves_dot_segments_lexically() {
  // Shared by AppState (frontend root, once) and the static fallback
  // (resolved request paths, per request).
  assert_eq!(
    normalize_path(Path::new("/web/./assets/../index.html")),
    PathBuf::from("/web/index.html")
  );
}

#[test]
fn normalize_path_clamps_at_roots_and_keeps_relative_parents() {
  // Relative paths keep every leading `..` (Node keeps them too).
  assert_eq!(normalize_path(Path::new("../..")), PathBuf::from("../.."));
  assert_eq!(
    normalize_path(Path::new("../../x")),
    PathBuf::from("../../x")
  );
  // Rooted paths clamp at the root instead of pushing `..` onto it.
  assert_eq!(normalize_path(Path::new("/../../x")), PathBuf::from("/x"));
  // Windows drive roots clamp for odd and even `..` counts alike.
  assert_eq!(
    normalize_path(Path::new("C:\\..\\..\\x")),
    PathBuf::from("C:/x")
  );
  assert_eq!(
    normalize_path(Path::new("C:\\..\\..\\..\\x")),
    PathBuf::from("C:/x")
  );
  // Mixed `.`/`..`: only real directory components are popped.
  assert_eq!(normalize_path(Path::new("./a/../b/..")), PathBuf::from(""));
  assert_eq!(
    normalize_path(Path::new("a/../../b")),
    PathBuf::from("../b")
  );
}

#[test]
fn backup_intervals_and_settings_keys_are_the_shared_values() {
  assert_eq!(BACKUP_SLOTS, ["daily", "weekly", "monthly"]);
  assert_eq!(backup_default_interval_hours("daily"), 24);
  assert_eq!(backup_default_interval_hours("weekly"), 168);
  assert_eq!(backup_default_interval_hours("monthly"), 720);
  assert_eq!(SETTINGS_KEY_SERVER_PORT, "server.port");
  assert_eq!(SETTINGS_KEY_CLOSE_BEHAVIOR, "desktop.closeBehavior");
  assert_eq!(
    SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
    "desktop.rememberCloseChoice"
  );
  assert_eq!(SETTINGS_KEY_BACKUP_SLOTS, "backup.slots");
  assert_eq!(SETTINGS_KEY_THEME_ID, "appearance.themeId");
  assert_eq!(SETTINGS_KEY_COLOR_SCHEME, "appearance.colorScheme");
  assert_eq!(SETTINGS_KEY_AI_TOOLS, "ai.tools");
  assert_eq!(SETTINGS_KEY_WINDOW_GEOMETRY, "window.geometry");
  assert_eq!(LOG_MAX_BYTES, 1_000_000);
  assert_eq!(LOG_MAX_ROTATED_FILES, 3);
}
#[test]
fn document_size_warning_has_one_definition() {
  // Strict `>` against the threshold, shared by every producer.
  assert!(exceeds_document_size_warning(51, 50));
  assert!(!exceeds_document_size_warning(50, 50));
  assert_eq!(
    crate::documents::trait_api::ExtractionWarning::document_size_warning().message,
    DOCUMENT_SIZE_WARNING_MESSAGE
  );
}
