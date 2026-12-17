use super::constants::{
  APP_NAME, APP_VERSION, ATTACHMENTS_DIR, BACKUPS_DIR, DATABASE_FILENAME, DEFAULT_HOST,
  DEFAULT_PORT, LOGS_DIR, LOG_FILENAME,
};
use std::path::{Path, PathBuf};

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
