//! The one shared application state (plan §2.2 `core/state.rs`):
//! `Arc<AppState>` carrying the typed config, the single-writer DB
//! worker handle, the frontend/themes directories and the logger.
//! Every handler and middleware receives this one value; no route opens
//! its own SQLite connection or re-derives a path (AGENTS.md §5).
//!
//! Settings reads go through `features/settings/repo.rs` against the
//! same worker — the convenience methods here are the one access path
//! the HTTP layer uses this round (the full settings API is Phase 5).

use crate::core::config::{
  AppConfig, CLIENT_DEBUG_RATE_LIMIT_MAX, CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS,
  CLIENT_ERROR_RATE_LIMIT_MAX, CLIENT_ERROR_RATE_LIMIT_WINDOW_MS, DEBUG_LOG_FILENAME,
  DEBUG_LOG_MAX_BYTES, DEBUG_LOG_MAX_ROTATED_FILES,
};
use crate::core::db::DbWorker;
use crate::core::error::Result;
use crate::core::logging::{LoggerOptions, SharedLogger};
use crate::documents::worker::ParserWorkerPool;
use crate::features::import::service::PreviewStore;
use crate::features::settings::repo::{self, AiToolsSettings, AppearanceSettings};
use crate::features::system::diagnostics::{
  RateLimiter, RotatingDebugEventSink, SharedDebugEventSink,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Shared backend state, injected into every handler/middleware.
pub struct AppState {
  /// Typed configuration (host/port/paths/limits source).
  pub config: AppConfig,
  /// The port the HTTP listener is actually serving on right now. Starts as
  /// `config.port` and is updated by the shell after an in-process listener
  /// rebind (`restart_server`), so `GET /api/settings/server` and its
  /// `restartRequired` comparison keep reading the live port exactly as Bun's
  /// `getCurrentPort` does. `config.port` stays the boot-time value.
  running_port: Arc<AtomicU16>,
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
  /// Per-process shutdown token (`randomUUID()` at bootstrap,
  /// `bootstrap.ts:294`): issued by `GET /api/shutdown/token`,
  /// required as the `x-rtwiki-shutdown-token` header on
  /// `POST /api/shutdown`, and scrubbed from every accepted
  /// diagnostics field before it reaches a log file. Never logged,
  /// never in a URL, never in the DB (`shutdown.ts:36`).
  pub shutdown_token: String,
  /// The one shutdown signal (Phase 5 Round C): cancelling it is
  /// the Rust counterpart of `coordinator.requestShutdown()`
  /// (`shutdown.ts:60`). Phase 9's shell lifecycle observes this
  /// token and runs the coordinator sequence (stop accepting →
  /// drain → full save → close DB → clear clean-exit marker →
  /// close logger); nothing here exits the process.
  pub shutdown_signal: CancellationToken,
  /// Opt-in client debug-event persistence (`DebugEventSink`,
  /// `app.ts:122`): production appends to
  /// `logs/rtwiki-debug.jsonl` through the rotating sink.
  pub debug_event_sink: SharedDebugEventSink,
  /// Rolling-window limiter for `POST /api/client-errors`
  /// (20/minute, `client-errors.ts:59-62`).
  pub client_error_limiter: Arc<RateLimiter>,
  /// Rolling-window limiter for `POST /api/client-debug-events`
  /// (120 batches/minute, `client-debug-events.ts:59-62`).
  pub client_debug_limiter: Arc<RateLimiter>,
  /// The bounded parser worker pool (Phase 6): every document extraction
  /// goes through it, so no HTTP path can run an unbounded parse.
  pub parser_pool: Arc<ParserWorkerPool>,
  /// Process-local preview store between `/api/import/preview` and
  /// `/api/import/confirm` (one per app instance, never a global).
  pub preview_store: Arc<PreviewStore>,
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
    // Production debug sink (`bootstrap.ts:456-468`): created eagerly
    // beside the main log so enabling Debug Mode never creates files
    // mid-session. The path derives from the typed config's log dir,
    // never from the cwd.
    let debug_event_sink: SharedDebugEventSink = Arc::new(RotatingDebugEventSink::new(
      config.log_dir.join(DEBUG_LOG_FILENAME),
      LoggerOptions {
        max_bytes: DEBUG_LOG_MAX_BYTES,
        max_rotated_files: DEBUG_LOG_MAX_ROTATED_FILES,
      },
    ));
    Self {
      shutdown_token: uuid::Uuid::new_v4().to_string(),
      shutdown_signal: CancellationToken::new(),
      debug_event_sink,
      client_error_limiter: Arc::new(RateLimiter::new(
        CLIENT_ERROR_RATE_LIMIT_MAX,
        Duration::from_millis(CLIENT_ERROR_RATE_LIMIT_WINDOW_MS),
      )),
      client_debug_limiter: Arc::new(RateLimiter::new(
        CLIENT_DEBUG_RATE_LIMIT_MAX,
        Duration::from_millis(CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS),
      )),
      parser_pool: Arc::new(ParserWorkerPool::new(
        crate::documents::worker::DEFAULT_PARSER_WORKER_CONCURRENCY,
      )),
      preview_store: Arc::new(PreviewStore::new()),
      running_port: Arc::new(AtomicU16::new(config.port)),
      config,
      db,
      logger,
      frontend_dist_dir,
      themes_dir,
    }
  }

  /// The live listening port (updated on an in-process rebind).
  pub fn current_port(&self) -> u16 {
    self.running_port.load(Ordering::Acquire)
  }

  /// Records the port the listener is now serving on. Called by the shell
  /// after a successful bind or rebind; never touches `config.port`.
  pub fn set_current_port(&self, port: u16) {
    self.running_port.store(port, Ordering::Release);
  }

  /// Overrides the parser worker pool (tests spawn the real binary).
  pub fn with_parser_pool(mut self, pool: Arc<ParserWorkerPool>) -> Self {
    self.parser_pool = pool;
    self
  }

  /// Overrides the preview store (tests use explicit bounds).
  pub fn with_preview_store(mut self, store: Arc<PreviewStore>) -> Self {
    self.preview_store = store;
    self
  }

  /// Overrides the generated shutdown token (tests; production
  /// always uses the per-process UUID from [`AppState::new`]).
  pub fn with_shutdown_token(mut self, token: impl Into<String>) -> Self {
    self.shutdown_token = token.into();
    self
  }

  /// Overrides the debug-event sink (tests inject collectors;
  /// production uses the rotating file sink from [`AppState::new`]).
  pub fn with_debug_event_sink(mut self, sink: SharedDebugEventSink) -> Self {
    self.debug_event_sink = sink;
    self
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
