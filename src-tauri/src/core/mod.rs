//! Shared backend infrastructure (plan §2.2 `core/`): typed config and
//! portable paths, the single typed error, the JSONL logger, and the
//! SQLite layer. Phase 2 adds only what its scope needs — no empty
//! abstractions, no HTTP types (Phase 4 owns the HTTP mapping).

pub mod config;
pub mod db;
pub mod error;
pub mod logging;

pub use config::{
  backup_default_interval_hours, create_config, find_project_root, resolve_runtime_paths,
  runtime_paths_for_exe_path, AppConfig, CreateConfigOverrides, RuntimePaths, APP_NAME,
  APP_VERSION, ATTACHMENTS_DIR, BACKUP_SLOTS, BACKUPS_DIR, COMPILED_EXE_BASENAMES,
  DATABASE_FILENAME, DEFAULT_HOST, DEFAULT_PORT, LOG_FILENAME, LOG_MAX_BYTES,
  LOG_MAX_ROTATED_FILES, LOGS_DIR, SETTINGS_KEY_AI_TOOLS, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_COLOR_SCHEME, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
  SETTINGS_KEY_SERVER_PORT, SETTINGS_KEY_THEME_ID, SHUTDOWN_FULL_SAVE_TIMEOUT_MS,
};
pub use error::{AppError, CoreError, Result};
pub use logging::{
  create_console_logger, create_logger, sanitize_path_for_log, ConsoleLogger, FileLogger,
  LogLevel, Logger, LoggerOptions, PathRedactionContext, SharedLogger,
};
