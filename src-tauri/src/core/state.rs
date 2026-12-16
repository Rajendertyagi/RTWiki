//! The one shared application state (plan §2.2 `core/state.rs`):
//! `Arc<AppState>` carrying the typed config, the single-writer DB
//! worker handle, the frontend/themes directories and the logger.
//! Every handler and middleware receives this one value; no route opens
//! its own SQLite connection or re-derives a path (AGENTS.md §5).
//!
//! Settings reads go through `features/settings/repo.rs` against the
//! same worker — the convenience methods here are the one access path
//! the HTTP layer uses this round (the full settings API is Phase 5).

use crate::core::config::AppConfig;
use crate::core::db::DbWorker;
use crate::core::error::Result;
use crate::core::logging::SharedLogger;
use crate::features::settings::repo::{self, AiToolsSettings, AppearanceSettings};
use std::path::PathBuf;
use std::sync::Arc;

/// Shared backend state, injected into every handler/middleware.
pub struct AppState {
  /// Typed configuration (host/port/paths/limits source).
  pub config: AppConfig,
  /// The single DB worker (one writer connection, bounded queue).
  pub db: Arc<DbWorker>,
  /// Structured logger (JSONL, redacted, rotating).
  pub logger: SharedLogger,
  /// Built frontend directory served by the static layer
  /// (`<exeDir>/web` compiled, `<repo>/build/web` in development —
  /// resolved by `core/config.rs`, never from the cwd).
  pub frontend_dist_dir: PathBuf,
  /// Theme JSON directory: `<frontendDistDir>/themes`, mirroring the
  /// `app.ts` default (`join(deps.frontendDistDir, 'themes')`,
  /// `app.ts:319,392`).
  pub themes_dir: PathBuf,
}

impl AppState {
  /// Builds state from explicit parts. `themes_dir` follows the Bun
  /// default derivation from the frontend directory.
  pub fn new(
    config: AppConfig,
    frontend_dist_dir: PathBuf,
    db: Arc<DbWorker>,
    logger: SharedLogger,
  ) -> Self {
    let themes_dir = frontend_dist_dir.join("themes");
    Self {
      config,
      db,
      logger,
      frontend_dist_dir,
      themes_dir,
    }
  }

  /// The configured bind host, admitted by the Host allowlist alongside
  /// loopback (`deps.host ?? DEFAULT_HOST`, `app.ts:229`).
  pub fn configured_host(&self) -> &str {
    &self.config.host
  }

  /// Reads the `ai.tools` settings (Bun defaults on unset/invalid).
  /// Errors only when the DB worker itself is unavailable; the
  /// `/api/ai/tools` handler maps that to Bun's catch-all
  /// `{enabled:false, groups:{}}` (`app.ts:361-365`).
  pub async fn read_ai_tools_settings(&self) -> Result<AiToolsSettings> {
    repo::read_ai_tools_settings(&self.db).await
  }

  /// Reads appearance settings for the pre-paint theme bootstrap
  /// (`readAppearanceSettings`, `settings/index.ts:270-283`, called
  /// without an available-theme set at `app.ts:393`).
  pub async fn read_appearance_settings(&self) -> Result<AppearanceSettings> {
    repo::read_appearance_settings(&self.db).await
  }
}
