//! Typed configuration and portable runtime paths.
//!
//! Port of `src/server/config/index.ts` plus the central constants from
//! `src/shared/constants/index.ts` that Phase 2 needs. Every value is
//! defined exactly once here (AGENTS.md §5); other modules import these
//! names instead of repeating literals.
//!
//! Path rules (ADR-005, `config/index.ts`):
//! - Compiled executable (`RTWiki.exe` / `RTWikiServer.exe`, see
//!   [`COMPILED_EXE_BASENAMES`]): every path derives from the executable
//!   directory — `data/`, `data/attachments/`, `data/backups/`, `logs/`,
//!   and the frontend assets in the sibling `web/` directory.
//! - Development: walk up from the executable/module location to the
//!   directory containing `package.json` (the repository root); runtime
//!   data lives in `<repo>/data` and `<repo>/logs`, frontend build output
//!   in `<repo>/build/web`.
//! - Never derived from the current working directory.

use crate::core::error::{CoreError, Result};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Central constants (single source of truth; values from
// `src/shared/constants/index.ts`)
// ---------------------------------------------------------------------------

pub const APP_NAME: &str = "RTWiki";
pub const APP_VERSION: &str = "0.1.0";
pub const DATABASE_FILENAME: &str = "rtwiki.sqlite";
pub const ATTACHMENTS_DIR: &str = "attachments";
pub const BACKUPS_DIR: &str = "backups";
pub const LOGS_DIR: &str = "logs";
pub const LOG_FILENAME: &str = "rtwiki.log";
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8080;

/// User-configurable ports must stay in the unprivileged range
/// (`MIN_USER_PORT`/`MAX_USER_PORT`, `src/shared/constants/index.ts:13-14`).
/// Port 0 is reserved for test auto-assignment and is never accepted from
/// settings.
pub const MIN_USER_PORT: i64 = 1024;
pub const MAX_USER_PORT: i64 = 65535;

/// Window close behaviours for the desktop shell (`CLOSE_BEHAVIORS`,
/// `src/shared/constants/index.ts:400`), in order.
pub const CLOSE_BEHAVIORS: [&str; 3] = ["ask", "minimize", "quit"];
pub const HEALTH_PATH: &str = "/health";
pub const RENDER_COMPILER_WORKER_PATH: &str = "/render-compiler-worker.js";

/// Ceiling for page create/update JSON bodies (`MAX_PAGE_JSON_BODY_BYTES`,
/// `src/shared/constants/index.ts:20`): 4 MiB.
pub const MAX_PAGE_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Ceiling for schedule entry/reminder/preset JSON bodies
/// (`MAX_SCHEDULE_JSON_BODY_BYTES`, `src/shared/constants/index.ts:84`):
/// 1 MiB. Also the shared JSON reader's default ceiling
/// (`src/server/utils/read-json.ts:61`).
pub const MAX_SCHEDULE_JSON_BODY_BYTES: usize = 1024 * 1024;

/// Groups that can be exposed through the derived AI tool manifest
/// (`AI_TOOL_GROUPS`, `src/shared/constants/index.ts:426`), in order.
pub const AI_TOOL_GROUPS: [&str; 5] = ["pages", "attachments", "schedule", "settings", "import"];

/// Valid colour-scheme choices (`COLOR_SCHEMES`,
/// `src/shared/constants/index.ts:431`), in order.
pub const COLOR_SCHEMES: [&str; 3] = ["auto", "light", "dark"];

/// Default appearance values (`src/server/settings/index.ts:266-267`).
pub const DEFAULT_THEME_ID: &str = "default";
pub const DEFAULT_COLOR_SCHEME: &str = "auto";

/// Bounded log rotation: current file plus at most this many rotated files
/// (`rtwiki.1.log` .. `rtwiki.3.log`).
pub const LOG_MAX_BYTES: u64 = 1_000_000;
pub const LOG_MAX_ROTATED_FILES: usize = 3;

/// The three fixed backup slots, in seeding order.
pub const BACKUP_SLOTS: [&str; 3] = ["daily", "weekly", "monthly"];

/// `rtwiki-backup-`: each slot file is the period name, not a timestamp
/// (`BACKUP_FILENAME_PREFIX`, `src/shared/constants/index.ts:474`).
pub const BACKUP_FILENAME_PREFIX: &str = "rtwiki-backup-";

/// Suffix on the in-progress backup, moved onto the slot only after
/// `VACUUM INTO` completes (`BACKUP_PARTIAL_SUFFIX`,
/// `src/shared/constants/index.ts:471`).
pub const BACKUP_PARTIAL_SUFFIX: &str = ".partial";

/// Backup schedule cadence: a periodic check plus a kickoff shortly after
/// startup (`BACKUP_CHECK_INTERVAL_MS` / `BACKUP_STARTUP_KICKOFF_MS`,
/// `src/shared/constants/index.ts:487-488`).
pub const BACKUP_CHECK_INTERVAL_MS: u64 = 4 * 60 * 60 * 1000;
pub const BACKUP_STARTUP_KICKOFF_MS: u64 = 5 * 60 * 1000;

/// Ceiling and floor on a configured backup interval, in hours
/// (`MIN_BACKUP_INTERVAL_HOURS`/`MAX_BACKUP_INTERVAL_HOURS`,
/// `src/shared/constants/index.ts:462-463`).
pub const MIN_BACKUP_INTERVAL_HOURS: i64 = 1;
pub const MAX_BACKUP_INTERVAL_HOURS: i64 = 24 * 365;

/// Default interval (hours) at which each backup slot becomes due.
pub fn backup_default_interval_hours(slot: &str) -> u64 {
  match slot {
    "daily" => 24,
    "weekly" => 24 * 7,
    "monthly" => 24 * 30,
    _ => 24,
  }
}

// Settings keys in the SQLite `settings` table
// (`src/shared/constants/index.ts:410-416`).
pub const SETTINGS_KEY_SERVER_PORT: &str = "server.port";
pub const SETTINGS_KEY_CLOSE_BEHAVIOR: &str = "desktop.closeBehavior";
pub const SETTINGS_KEY_REMEMBER_CLOSE_CHOICE: &str = "desktop.rememberCloseChoice";
pub const SETTINGS_KEY_BACKUP_SLOTS: &str = "backup.slots";
pub const SETTINGS_KEY_THEME_ID: &str = "appearance.themeId";
pub const SETTINGS_KEY_COLOR_SCHEME: &str = "appearance.colorScheme";
pub const SETTINGS_KEY_AI_TOOLS: &str = "ai.tools";

/// Basenames identifying a compiled portable executable (browser-first
/// artifact and desktop sidecar). Single source of truth for compiled-mode
/// detection (ADR-005, ADR-011).
pub const COMPILED_EXE_BASENAMES: [&str; 4] =
  ["RTWiki.exe", "RTWiki", "RTWikiServer.exe", "RTWikiServer"];

/// Bounded time allowed for the full save at shutdown, in milliseconds
/// (`SHUTDOWN_FULL_SAVE_TIMEOUT_MS`).
pub const SHUTDOWN_FULL_SAVE_TIMEOUT_MS: u64 = 3_000;

/// Bounded time allowed to drain in-flight work at shutdown, in
/// milliseconds (`SHUTDOWN_DRAIN_TIMEOUT_MS`).
pub const SHUTDOWN_DRAIN_TIMEOUT_MS: u64 = 2_000;

/// Marker written into `data/` once a startup has passed every check, and
/// removed on a clean exit (`CLEAN_EXIT_MARKER_FILENAME`,
/// `src/shared/constants/index.ts:388`). Its presence at the next start
/// means the previous run did not close cleanly.
pub const CLEAN_EXIT_MARKER_FILENAME: &str = "clean-exit";

/// Prefix of the database copy a restore moves aside before replacing it
/// (`PRE_RESTORE_FILENAME_PREFIX`, `src/shared/constants/index.ts:481`).
/// The `-wal`/`-shm` sidecars are moved under the same base name.
pub const PRE_RESTORE_FILENAME_PREFIX: &str = "rtwiki.pre-restore-";

/// Header carrying the per-process shutdown token
/// (`SHUTDOWN_TOKEN_HEADER`, `src/shared/constants/index.ts:291`).
pub const SHUTDOWN_TOKEN_HEADER: &str = "x-rtwiki-shutdown-token";

/// Sanitized frontend-error reporting endpoint limits
/// (`MAX_CLIENT_ERROR_BODY_BYTES` / `CLIENT_ERROR_RATE_LIMIT_*`,
/// `src/shared/constants/index.ts:300-302`): 8 KiB body, 20 reports/minute.
pub const MAX_CLIENT_ERROR_BODY_BYTES: usize = 8 * 1024;
pub const CLIENT_ERROR_RATE_LIMIT_MAX: usize = 20;
pub const CLIENT_ERROR_RATE_LIMIT_WINDOW_MS: u64 = 60_000;

/// Largest accepted attachment upload, in bytes
/// (`PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES`, `src/shared/constants/index.ts:177`):
/// 100 MiB. Bounds what arrives; the parser boundary re-checks it before any
/// parse (Phase 6 `ParseLimits::max_input_bytes`).
pub const PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES: u64 = 100 * 1024 * 1024;

/// Advisory document-size warning threshold, in bytes
/// (`DOCUMENT_SIZE_WARNING_BYTES`, `src/shared/constants/index.ts:222`): 50 MiB.
/// Advisory only — a document over it is still stored and indexed, with a
/// `document_size_warning` ingest warning.
pub const DOCUMENT_SIZE_WARNING_BYTES: u64 = 50 * 1024 * 1024;

/// Ceiling on the uncompressed size of a document's ZIP container, in bytes
/// (`DOCUMENT_MAX_UNCOMPRESSED_BYTES`, `src/shared/constants/index.ts:244`):
/// 512 MiB. Enforced pre-parse from the ZIP central directory (Phase 6).
pub const DOCUMENT_MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

/// Ceiling on the number of entries in a document's ZIP container
/// (`DOCUMENT_MAX_ZIP_ENTRIES`, `src/shared/constants/index.ts:255`): 10,000.
pub const DOCUMENT_MAX_ZIP_ENTRIES: usize = 10_000;

/// Ceiling on table cells materialised from a single document
/// (`DOCUMENT_MAX_TABLE_CELLS`, `src/shared/constants/index.ts:270`): 1,000,000.
pub const DOCUMENT_MAX_TABLE_CELLS: usize = 1_000_000;

/// Wall-clock ceiling for one document parse, in milliseconds
/// (`DOCUMENT_PARSE_TIMEOUT_MS`, `src/shared/constants/index.ts:283`): 30 s.
/// In Rust this is a hard worker-process deadline (Phase 6 §6.3), not a
/// cooperative timer.
pub const DOCUMENT_PARSE_TIMEOUT_MS: u64 = 30_000;

/// The one shared 100,000-character text cap
/// (`MAX_TEXT_SOURCE_CHARS`, `src/shared/constants/index.ts:40`), counted in
/// UTF-16 code units to match JavaScript `.length` semantics (Phase 6
/// search-text truncation and the signature-less `truncated` flag).
pub const MAX_TEXT_SOURCE_CHARS: usize = 100_000;

/// Ceiling on total pixels (width × height) of an uploaded image
/// (`PROVISIONAL_MAX_IMAGE_PIXELS`, `src/shared/constants/index.ts:290`):
/// 50 MP. Read from the file's own header at ingest, never after a decode.
pub const PROVISIONAL_MAX_IMAGE_PIXELS: u64 = 50_000_000;

/// Import preview store bounds (`IMPORT_PREVIEW_*`,
/// `src/shared/constants/index.ts:126-148`). A preview holds prepared bytes
/// in memory until confirm consumes them: entries expire after the TTL,
/// at most this many entries are retained, the aggregate byte budget evicts
/// the oldest first, and one preview may hold at most this many files.
pub const IMPORT_PREVIEW_TTL_MS: u64 = 10 * 60 * 1000;
pub const IMPORT_PREVIEW_MAX_ENTRIES: usize = 32;
pub const IMPORT_PREVIEW_MAX_TOTAL_BYTES: usize = 256 * 1024 * 1024;
pub const IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW: usize = 50;

/// Largest number of data rows rendered into a Markdown table for a `.csv`
/// (`CSV_TABLE_MAX_ROWS`, `src/shared/constants/index.ts:166`): 1,000. Beyond
/// this the table is bounded with a `csv/truncated` warning, never silently.
pub const CSV_TABLE_MAX_ROWS: usize = 1_000;

/// Opt-in structured client debug logging (Debug Mode) limits and file
/// (`DEBUG_LOG_FILENAME` / `DEBUG_LOG_MAX_*` / `MAX_CLIENT_DEBUG_BODY_BYTES`
/// / `CLIENT_DEBUG_RATE_LIMIT_*` / `CLIENT_DEBUG_MAX_EVENTS_PER_BATCH`,
/// `src/shared/constants/index.ts:307-314`): events append as JSONL to
/// `logs/rtwiki-debug.jsonl` with the same bounded rotation as the main log.
pub const DEBUG_LOG_FILENAME: &str = "rtwiki-debug.jsonl";
pub const DEBUG_LOG_MAX_BYTES: u64 = 1_000_000;
pub const DEBUG_LOG_MAX_ROTATED_FILES: usize = 3;
pub const MAX_CLIENT_DEBUG_BODY_BYTES: usize = 32 * 1024;
pub const CLIENT_DEBUG_RATE_LIMIT_MAX: usize = 120;
pub const CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS: u64 = 60_000;
pub const CLIENT_DEBUG_MAX_EVENTS_PER_BATCH: usize = 100;

// ---------------------------------------------------------------------------
// AppConfig — port of `createConfig` / `AppConfig`
// ---------------------------------------------------------------------------

/// Application configuration. Mirrors the TypeScript `AppConfig` shape;
/// `frontend_dist_dir` here follows `createConfig` (`<base>/dist/web`),
/// while [`RuntimePaths`] carries the compiled/dev-aware frontend dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
  pub name: String,
  pub version: String,
  pub host: String,
  pub port: u16,
  pub frontend_dist_dir: PathBuf,
  pub data_dir: PathBuf,
  pub database_filename: String,
  pub attachment_dir: String,
  pub backup_dir: String,
  pub log_dir: PathBuf,
  pub log_filename: String,
}

/// Overrides for [`create_config`], mirroring `CreateConfigOverrides`.
#[derive(Debug, Clone, Default)]
pub struct CreateConfigOverrides {
  pub host: Option<String>,
  pub port: Option<u16>,
}

/// Port of `createConfig(baseDir, overrides)`.
pub fn create_config(base_dir: &Path, overrides: CreateConfigOverrides) -> AppConfig {
  AppConfig {
    name: APP_NAME.to_string(),
    version: APP_VERSION.to_string(),
    host: overrides.host.unwrap_or_else(|| DEFAULT_HOST.to_string()),
    port: overrides.port.unwrap_or(DEFAULT_PORT),
    frontend_dist_dir: base_dir.join("dist").join("web"),
    data_dir: base_dir.join("data"),
    database_filename: DATABASE_FILENAME.to_string(),
    attachment_dir: ATTACHMENTS_DIR.to_string(),
    backup_dir: BACKUPS_DIR.to_string(),
    log_dir: base_dir.join(LOGS_DIR),
    log_filename: LOG_FILENAME.to_string(),
  }
}

// ---------------------------------------------------------------------------
// RuntimePaths — port of `resolveRuntimePaths` / `RuntimePaths`
// ---------------------------------------------------------------------------

/// Portable runtime paths, resolved from the executable location (or, in
/// development, from the repository root found by walking up to
/// `package.json`). Never cwd-derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
  pub exe_dir: PathBuf,
  /// True when running as the compiled portable executable.
  pub compiled: bool,
  pub data_dir: PathBuf,
  pub database_path: PathBuf,
  pub attachments_dir: PathBuf,
  pub backups_dir: PathBuf,
  pub log_dir: PathBuf,
  pub log_path: PathBuf,
  pub frontend_dist_dir: PathBuf,
}

impl RuntimePaths {
  /// Pure constructor from an explicit base directory and mode. This is
  /// the testable core of the port: no environment access.
  ///
  /// - Compiled: frontend assets are the sibling `web/` directory
  ///   (`<exeDir>/web`); data/logs sit beside the executable.
  /// - Development: `exe_dir` is already the repository root (see
  ///   [`find_project_root`]); frontend build output is
  ///   `<repo>/build/web`.
  pub fn from_base(base_dir: &Path, compiled: bool) -> Self {
    let frontend_dist_dir = if compiled {
      base_dir.join("web")
    } else {
      base_dir.join("build").join("web")
    };
    Self {
      exe_dir: base_dir.to_path_buf(),
      compiled,
      data_dir: base_dir.join("data"),
      database_path: base_dir.join("data").join(DATABASE_FILENAME),
      attachments_dir: base_dir.join("data").join(ATTACHMENTS_DIR),
      backups_dir: base_dir.join("data").join(BACKUPS_DIR),
      log_dir: base_dir.join(LOGS_DIR),
      log_path: base_dir.join(LOGS_DIR).join(LOG_FILENAME),
      frontend_dist_dir,
    }
  }
}

/// True when `basename` is one of [`COMPILED_EXE_BASENAMES`].
pub fn is_compiled_exe_basename(basename: &str) -> bool {
  COMPILED_EXE_BASENAMES.contains(&basename)
}

/// Resolve runtime paths from an explicit executable path (pure apart from
/// the `package.json` walk in dev mode). Mirrors `getRuntimeBase` +
/// `resolveRuntimePaths`:
///
/// - basename in [`COMPILED_EXE_BASENAMES`] → compiled, base = exe dir.
/// - otherwise → development: walk up from the exe dir to the directory
///   containing `package.json`; that directory is the base. If none is
///   found, [`find_project_root`] returns the start directory (the
///   TypeScript behaviour), so paths stay exe-relative rather than
///   cwd-relative.
pub fn runtime_paths_for_exe_path(exe_path: &Path) -> Result<RuntimePaths> {
  let exe_dir = exe_path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .map(Path::to_path_buf)
    .unwrap_or_else(|| PathBuf::from("."));
  let basename = exe_path
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  if is_compiled_exe_basename(&basename) {
    return Ok(RuntimePaths::from_base(&exe_dir, true));
  }
  let root = find_project_root(&exe_dir);
  Ok(RuntimePaths::from_base(&root, false))
}

/// Resolve runtime paths for the current process from
/// `std::env::current_exe()` — never from the current working directory.
/// Errors only when the executable path cannot be determined at all
/// (the TypeScript fallback throw in `getRuntimeBase`).
pub fn resolve_runtime_paths() -> Result<RuntimePaths> {
  let exe_path = std::env::current_exe()
    .map_err(|e| CoreError::Config(format!("could not determine executable path: {e}")))?;
  runtime_paths_for_exe_path(&exe_path)
}

/// Walk up from `start` to the directory containing `package.json`.
/// Returns `start` unchanged when no ancestor contains one (matching
/// `findProjectRoot` in `config/index.ts`).
pub fn find_project_root(start: &Path) -> PathBuf {
  let mut dir = start.to_path_buf();
  loop {
    if dir.join("package.json").exists() {
      return dir;
    }
    match dir.parent() {
      Some(parent) if parent != dir => dir = parent.to_path_buf(),
      _ => return start.to_path_buf(),
    }
  }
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
    let paths = runtime_paths_for_exe_path(Path::new("C:/app/RTWiki.exe"))
      .expect("compiled paths resolve");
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

    // The sidecar basename is compiled mode too (ADR-011).
    let sidecar = runtime_paths_for_exe_path(Path::new("C:/app/RTWikiServer.exe"))
      .expect("sidecar paths resolve");
    assert!(sidecar.compiled);
    assert_eq!(sidecar.database_path, paths.database_path);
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
    assert_eq!(paths.database_path, root.join("data").join(DATABASE_FILENAME));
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
    assert_eq!(LOG_MAX_BYTES, 1_000_000);
    assert_eq!(LOG_MAX_ROTATED_FILES, 3);
  }
}
