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
pub use crate::core::shutdown_intent::{
  AdmissionCloser, ShutdownAction, ShutdownIntent, ShutdownIntentSnapshot,
};
use crate::documents::worker::ParserWorkerPool;
use crate::features::import::service::PreviewStore;
use crate::features::settings::repo::{self, AiToolsSettings, AppearanceSettings, DesktopSettings};
use crate::features::system::diagnostics::{
  RateLimiter, RotatingDebugEventSink, SharedDebugEventSink,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio_util::sync::CancellationToken;

/// A shell-supplied listener for a successful desktop-settings write. The
/// desktop shell keeps an in-memory close-behaviour cache that Alt+F4 and the
/// taskbar close read synchronously, so it must never lag the stored value;
/// the shell installs one through
/// [`AppState::with_desktop_settings_observer`]. `None` in headless tests and
/// the browser build.
pub type DesktopSettingsObserver = Arc<dyn Fn(&DesktopSettings) + Send + Sync>;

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
  /// [`frontend_dist_dir`](Self::frontend_dist_dir) with `.`/`..`
  /// resolved once at construction, so the static fallback does not
  /// re-normalise the root on every request.
  frontend_root: PathBuf,
  /// The configured bind host lowercased once for the Host allowlist
  /// (the header hostname is lowercased per request).
  configured_host_lowercase: String,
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
  /// Unique per running backend process, exposed by restore status so
  /// frontend reconciliation can distinguish a fresh launch from a stale tab.
  pub boot_id: String,
  /// The one shutdown signal (Phase 5 Round C): cancelling it is
  /// the Rust counterpart of `coordinator.requestShutdown()`
  /// (`shutdown.ts:60`). Replaced by [`Self::shutdown_intent`] in Group C
  /// Commit C2.
  pub shutdown_signal: CancellationToken,
  /// Upgrade-only process shutdown intent shared with `ShellState` and the
  /// persistent shutdown coordinator (Package 2 Group C).
  pub shutdown_intent: Arc<ShutdownIntent>,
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
  /// Shared cache for the pre-paint theme bootstrap injected into the SPA
  /// document (only the per-request nonce changes between navigations).
  pub theme_bootstrap_cache: ThemeBootstrapCache,
  /// Shared cache for the available-theme listing (`GET
  /// /api/settings/appearance` and the validate-on-PUT): one per
  /// application instance, never a process global. The directory scan runs
  /// on the blocking pool; the lock is held only around one entry.
  pub theme_list_cache: Arc<ThemeListCache>,
  /// Notified after `PUT /api/settings/desktop` stored a new value, so the
  /// desktop shell's close-behaviour cache is never stale.
  desktop_settings_observer: Option<DesktopSettingsObserver>,
  /// File-operation implementation used by `POST /api/backup/restore`.
  /// Defaults to [`crate::features::backup::RealRestoreFileOps`].
  pub restore_file_ops: Arc<dyn crate::features::backup::RestoreFileOps>,
}

impl AppState {
  /// Builds state from explicit parts, initializing a default parser pool.
  /// Production startup uses [`Self::new_with_parser_pool`] so parser reaper
  /// initialization failures propagate through startup cleanup (`F4`).
  pub fn new(
    config: AppConfig,
    frontend_dist_dir: PathBuf,
    db: Arc<DbWorker>,
    logger: SharedLogger,
  ) -> Self {
    let parser_pool = Arc::new(ParserWorkerPool::new(
      crate::documents::worker::DEFAULT_PARSER_WORKER_CONCURRENCY,
    ));
    Self::new_with_parser_pool(config, frontend_dist_dir, db, logger, parser_pool)
  }

  /// Builds state with an already-initialized [`ParserWorkerPool`] (`F4`).
  pub fn new_with_parser_pool(
    config: AppConfig,
    frontend_dist_dir: PathBuf,
    db: Arc<DbWorker>,
    logger: SharedLogger,
    parser_pool: Arc<ParserWorkerPool>,
  ) -> Self {
    let themes_dir = frontend_dist_dir.join("themes");
    let frontend_root = crate::core::config::normalize_path(&frontend_dist_dir);
    let configured_host_lowercase = config.host.to_lowercase();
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
      boot_id: uuid::Uuid::new_v4().to_string(),
      shutdown_signal: CancellationToken::new(),
      shutdown_intent: Arc::new(ShutdownIntent::new()),
      debug_event_sink,
      client_error_limiter: Arc::new(RateLimiter::new(
        CLIENT_ERROR_RATE_LIMIT_MAX,
        Duration::from_millis(CLIENT_ERROR_RATE_LIMIT_WINDOW_MS),
      )),
      client_debug_limiter: Arc::new(RateLimiter::new(
        CLIENT_DEBUG_RATE_LIMIT_MAX,
        Duration::from_millis(CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS),
      )),
      parser_pool,
      preview_store: Arc::new(PreviewStore::new()),
      theme_bootstrap_cache: ThemeBootstrapCache::default(),
      theme_list_cache: Arc::new(ThemeListCache::default()),
      running_port: Arc::new(AtomicU16::new(config.port)),
      config,
      db,
      logger,
      frontend_dist_dir,
      frontend_root,
      configured_host_lowercase,
      themes_dir,
      desktop_settings_observer: None,
      restore_file_ops: Arc::new(crate::features::backup::RealRestoreFileOps),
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

  /// Overrides the restore file-operation implementation (tests inject a
  /// deterministic preservation barrier around `RealRestoreFileOps`).
  pub fn with_restore_file_ops(
    mut self,
    ops: Arc<dyn crate::features::backup::RestoreFileOps>,
  ) -> Self {
    self.restore_file_ops = ops;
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

  /// Installs the shell-owned [`ShutdownIntent`] so routes and restore
  /// settlement share the same upgrade-only intent as the desktop shell.
  pub fn with_shutdown_intent(mut self, intent: Arc<ShutdownIntent>) -> Self {
    self.shutdown_intent = intent;
    self
  }

  /// Overrides the debug-event sink (tests inject collectors;
  /// production uses the rotating file sink from [`AppState::new`]).
  pub fn with_debug_event_sink(mut self, sink: SharedDebugEventSink) -> Self {
    self.debug_event_sink = sink;
    self
  }

  /// Installs the desktop shell's observer for successful desktop-settings
  /// writes (tests inject a recorder; the embedded backend passes the shell's
  /// close-behaviour cache updater).
  pub fn with_desktop_settings_observer(
    mut self,
    observer: Option<DesktopSettingsObserver>,
  ) -> Self {
    self.desktop_settings_observer = observer;
    self
  }

  /// Notifies the installed desktop-settings observer, if any. Called only
  /// after the database write succeeded, so the shell cache never changes on
  /// a refused write.
  pub fn notify_desktop_settings(&self, settings: &DesktopSettings) {
    if let Some(observer) = &self.desktop_settings_observer {
      observer(settings);
    }
  }

  /// The configured bind host, admitted by the Host allowlist alongside
  /// loopback (`deps.host ?? DEFAULT_HOST`, `app.ts:229`).
  pub fn configured_host(&self) -> &str {
    &self.config.host
  }

  /// The configured bind host lowercased once at construction, for the
  /// per-request Host comparison.
  pub fn configured_host_lowercase(&self) -> &str {
    &self.configured_host_lowercase
  }

  /// The frontend root normalised once at construction; the static
  /// fallback joins request paths onto it without re-normalising.
  pub fn frontend_root(&self) -> &Path {
    &self.frontend_root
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

/// One cached pre-paint theme bootstrap plus the key it was built for.
struct CachedThemeBootstrap {
  theme_id: String,
  color_scheme: String,
  theme_mtime: Option<SystemTime>,
  default_mtime: Option<SystemTime>,
  script: String,
  style: String,
}

/// Shared cache for the SPA pre-paint theme bootstrap (`html_response`):
/// rebuilding ~68 CSS variables and two scheme blocks on every
/// navigation is wasted work when only the per-request nonce changes.
/// What it avoids is the theme-file read/parse and the CSS assembly and
/// script build, not the database read: `read_appearance_settings` and
/// the theme-file mtime stats still run on every HTML response, because
/// the key itself comes from them.
///
/// Keyed by theme id, colour scheme and the mtimes of the theme file and
/// the `default` fallback, so editing a theme invalidates naturally;
/// `PUT /api/settings/appearance` also clears it explicitly.
///
/// Known limitation: the mtime half of the key is all the cache sees of
/// the theme files' contents. A rewrite that preserves the mtime (a tool
/// restoring timestamps, a same-second edit on a coarse filesystem, or
/// an in-place content change with the timestamp copied back) is a cache
/// hit, so the stale bootstrap is served until the appearance PUT
/// invalidates the entry or the mtime changes. Content hashing was
/// deliberately not used: it would read every theme file on each HTML
/// response, the cost this cache exists to avoid.
#[derive(Default)]
pub struct ThemeBootstrapCache {
  cached: Mutex<Option<CachedThemeBootstrap>>,
}

impl ThemeBootstrapCache {
  /// The cached `(script, style)` when every key component matches.
  pub fn get(
    &self,
    theme_id: &str,
    color_scheme: &str,
    theme_mtime: Option<SystemTime>,
    default_mtime: Option<SystemTime>,
  ) -> Option<(String, String)> {
    let guard = self
      .cached
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = guard.as_ref()?;
    if entry.theme_id == theme_id
      && entry.color_scheme == color_scheme
      && entry.theme_mtime == theme_mtime
      && entry.default_mtime == default_mtime
    {
      Some((entry.script.clone(), entry.style.clone()))
    } else {
      None
    }
  }

  /// Stores a freshly built bootstrap under its key.
  pub fn insert(
    &self,
    theme_id: &str,
    color_scheme: &str,
    theme_mtime: Option<SystemTime>,
    default_mtime: Option<SystemTime>,
    script: String,
    style: String,
  ) {
    let mut guard = self
      .cached
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(CachedThemeBootstrap {
      theme_id: theme_id.to_string(),
      color_scheme: color_scheme.to_string(),
      theme_mtime,
      default_mtime,
      script,
      style,
    });
  }

  /// Drops the entry (appearance settings changed).
  pub fn invalidate(&self) {
    let mut guard = self
      .cached
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
  }
}

/// One cached theme listing: the directory mtime it was built from and the
/// parsed `(id, display name)` pairs.
struct ThemeCacheEntry {
  mtime: Option<SystemTime>,
  themes: Vec<(String, String)>,
}

/// Shared cache for the available-theme listing
/// (`features/settings/routes/themes.rs`): the appearance GET and the
/// validate-on-PUT both list themes, so without this every call re-reads and
/// re-parses every theme JSON. One entry per themes directory ever seen; the
/// application has exactly one. Owned by [`AppState`], so two app instances
/// in one process (tests) never share a listing.
///
/// The lock is held only to read or replace an entry, never across
/// filesystem I/O or an await: the scan runs inside
/// `tokio::task::spawn_blocking` and takes the lock after it has finished
/// reading. A poisoned lock is recovered (`into_inner`) because the cached
/// value is a plain listing, not an invariant a panic could leave
/// half-updated.
#[derive(Default)]
pub struct ThemeListCache {
  entries: Mutex<Option<HashMap<PathBuf, ThemeCacheEntry>>>,
}

impl ThemeListCache {
  /// The cached listing for `themes_dir` when it was built from the same
  /// directory mtime.
  pub(crate) fn get(
    &self,
    themes_dir: &Path,
    mtime: Option<SystemTime>,
  ) -> Option<Vec<(String, String)>> {
    let entries = self
      .entries
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = entries.as_ref()?.get(themes_dir)?;
    if entry.mtime == mtime {
      Some(entry.themes.clone())
    } else {
      None
    }
  }

  /// Stores a freshly scanned listing under the mtime it was built from.
  pub(crate) fn update(
    &self,
    themes_dir: &Path,
    mtime: Option<SystemTime>,
    themes: Vec<(String, String)>,
  ) {
    let mut entries = self
      .entries
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    entries
      .get_or_insert_with(HashMap::new)
      .insert(themes_dir.to_path_buf(), ThemeCacheEntry { mtime, themes });
  }

  /// Drops every cached listing.
  pub fn invalidate(&self) {
    let mut entries = self
      .entries
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    *entries = None;
  }

  /// Poisons the backing lock from a panicking thread, so the recovery path
  /// (`into_inner`) can be exercised deterministically in tests.
  #[cfg(test)]
  pub(crate) fn poison(&self) {
    let _guard = self.entries.lock().expect("the cache lock is fresh");
    panic!("poison the theme-list cache");
  }

  /// Whether the backing lock is poisoned (asserted by the recovery test).
  #[cfg(test)]
  pub(crate) fn is_poisoned(&self) -> bool {
    self.entries.is_poisoned()
  }
}
