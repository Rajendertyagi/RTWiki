//! Shared backend infrastructure (plan §2.2 `core/`): typed config and
//! portable paths, the single typed error, the JSONL logger, and the
//! SQLite layer. Phase 2 adds only what its scope needs — no empty
//! abstractions, no HTTP types (Phase 4 owns the HTTP mapping).

pub mod config;
pub mod db;
pub mod error;
pub mod logging;
pub mod shutdown_intent;
pub mod state;

pub use config::{
  backup_default_interval_hours, create_config, find_project_root, resolve_runtime_paths,
  runtime_paths_for_exe_path, AppConfig, CreateConfigOverrides, RuntimePaths, AI_TOOL_GROUPS,
  APP_NAME, APP_VERSION, ATTACHMENTS_DIR, BACKUPS_DIR, BACKUP_SLOTS,
  CLIENT_DEBUG_MAX_EVENTS_PER_BATCH, CLIENT_DEBUG_RATE_LIMIT_MAX,
  CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS, CLIENT_ERROR_RATE_LIMIT_MAX,
  CLIENT_ERROR_RATE_LIMIT_WINDOW_MS, CLOSE_BEHAVIORS, COLOR_SCHEMES, COMPILED_EXE_BASENAMES,
  DATABASE_FILENAME, DEBUG_LOG_FILENAME, DEBUG_LOG_MAX_BYTES, DEBUG_LOG_MAX_ROTATED_FILES,
  DEFAULT_COLOR_SCHEME, DEFAULT_HOST, DEFAULT_PORT, DEFAULT_THEME_ID, HEALTH_PATH, LOGS_DIR,
  LOG_FILENAME, LOG_MAX_BYTES, LOG_MAX_ROTATED_FILES, MAX_BACKUP_INTERVAL_HOURS,
  MAX_CLIENT_DEBUG_BODY_BYTES, MAX_CLIENT_ERROR_BODY_BYTES, MAX_PAGE_JSON_BODY_BYTES,
  MAX_SCHEDULE_JSON_BODY_BYTES, MAX_USER_PORT, MIN_BACKUP_INTERVAL_HOURS, MIN_USER_PORT,
  RENDER_COMPILER_WORKER_PATH, SETTINGS_KEY_AI_TOOLS, SETTINGS_KEY_BACKUP_SLOTS,
  SETTINGS_KEY_CLOSE_BEHAVIOR, SETTINGS_KEY_COLOR_SCHEME, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
  SETTINGS_KEY_SERVER_PORT, SETTINGS_KEY_THEME_ID, SETTINGS_KEY_WINDOW_GEOMETRY,
  SHUTDOWN_FULL_SAVE_TIMEOUT_MS, SHUTDOWN_TOKEN_HEADER,
};
pub use error::{
  forbidden_response, internal_error_response, json_error, json_error_with_code,
  not_found_response, AppError, CoreError, Result, PAGE_VERSION_CONFLICT_MESSAGE,
};
pub use logging::{
  create_console_logger, create_logger, sanitize_path_for_log, ConsoleLogger, FileLogger, LogLevel,
  Logger, LoggerOptions, PathRedactionContext, SharedLogger,
};
pub use shutdown_intent::{
  AdmissionCloser, LifecycleCause, ShutdownAction, ShutdownIntent, ShutdownIntentSnapshot,
};
pub use state::{AppState, DesktopSettingsObserver};

/// The time left until `end`, or zero once it has passed. One definition for
/// staged operations that share a single deadline instead of granting every
/// stage the full one again.
pub(crate) fn remaining_until(end: tokio::time::Instant) -> std::time::Duration {
  end.saturating_duration_since(tokio::time::Instant::now())
}

/// Best-effort text for a panic payload (`panic!("...")`, `panic!("{}", x)` or
/// a non-string payload). Shared by the DB worker's job containment and the
/// desktop shell's panic hook so both report the same text for the same panic.
pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
  if let Some(text) = payload.downcast_ref::<&str>() {
    (*text).to_string()
  } else if let Some(text) = payload.downcast_ref::<String>() {
    text.clone()
  } else {
    "non-string panic payload".to_string()
  }
}

thread_local! {
  /// Set on a thread while it runs a DB-worker job under the worker's
  /// `catch_unwind`. The desktop shell's panic hook reads it to tell a
  /// contained worker panic (the database keeps serving) from an unhandled
  /// one (the process may be going down).
  static PANIC_CONTAINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks the current thread as inside (or no longer inside) the DB worker's
/// job containment. The worker sets it before `catch_unwind` and clears it
/// after the catch returns, so it is false again even when the job panicked.
pub(crate) fn set_panic_contained(contained: bool) {
  let _ = PANIC_CONTAINED.try_with(|flag| flag.set(contained));
}

/// Whether the current thread is running a contained DB-worker job. Read from
/// the panic hook, so it must never panic itself (hence `try_with`).
pub(crate) fn is_panic_contained() -> bool {
  PANIC_CONTAINED
    .try_with(std::cell::Cell::get)
    .unwrap_or(false)
}
