//! RTWiki desktop shell (ADR-011).
//!
//! A thin Tauri 2 + WebView2 host for the existing web UI. The shell owns only
//! native concerns — window, tray icon, autostart registration, portable
//! window geometry, close behaviour and the backend's process model. All
//! application logic stays in the backend; the webview loads the same loopback
//! URL a browser would.
//!
//! Process model after the Phase 9 cutover (default):
//! ```text
//! RTWiki.exe (this shell)
//!   ├─ reads the SQLite settings table for the listening port (Settings-managed)
//!   ├─ starts the Rust backend IN-PROCESS (shell/backend.rs):
//!   │    Lifecycle startup -> Axum listener on 127.0.0.1:<port>
//!   ├─ polls GET /health until 200, then shows the window
//!   ├─ restarts just the listener on a port change (in-process rebind)
//!   └─ on Quit: bounded shutdown (drain -> full save -> DB close -> marker)
//! ```
//! Closing the window follows the SQLite `desktop.closeBehavior` setting (ask / minimize / quit).
//! `RTWiki.exe --browser` keeps browser mode: no window, tray stays resident, and
//! the system browser is opened at the same URL (`--no-open` suppresses it).
//!
//! **Rollback path.** `RTWIKI_SHELL_BACKEND=sidecar` restores the previous
//! process model unchanged: spawn and supervise `RTWikiServer.exe`
//! (`sidecar.rs`, `job.rs`). Both code paths stay compiled; the switch only
//! changes what the shell *uses* by default. The Bun backend itself
//! (`src/server`, scripts, sidecar) is kept.
//!
//! Custom window chrome: on Windows the native title bar is removed
//! (`decorations(false)`); the frontend renders its own title bar + tab strip
//! via `<WindowChrome>` in `src/web/components/window-chrome.tsx`. Close
//! behaviour is read fresh from Rust on every click via the
//! `get_close_behavior` invoke command so Settings changes apply without restart.
//!
//! The Rust-side `on_close_request` handler acts as a safety net: it fires
//! whenever `win.close()` is called (including from the JS chrome), so the
//! behaviour is always honoured even if the JS component fails to load.

/// Phase 2 backend foundation (plan §2.2 `core/`): config/paths, logger,
/// typed errors and the single-writer SQLite worker with the exact
/// 001–017 migration port. Public so `src-tauri/tests/` can exercise it
/// in-process; the spike and shell are unchanged.
pub mod core;
/// Phase 6 Round A document parser boundary (plan §2.2 `documents/`):
/// byte-first detection, resource limits, the anydoc + text/CSV adapters
/// behind the `DocumentParser` trait, and the worker-process hard timeout.
/// No HTTP routes (Phase 7 owns ingestion routes).
pub mod documents;
/// Phase 3 Round A backend slices (plan §2.2 `features/`): pages
/// models/repo/search. Public so `src-tauri/tests/` can exercise the
/// repository and extraction in-process; no HTTP routes yet (Phase 4).
pub mod features;
/// Phase 4 Round A HTTP infrastructure (plan §2.2 `http/`): router,
/// middleware (Host allowlist, same-origin, headers/nonce/CSP, JSON
/// limits), static SPA serving, `/health`, OpenAPI + AI-manifest
/// plumbing. No listener is bound yet (Phase 9); the spike router is
/// separate and untouched.
pub mod http;
/// Phase 8 Round B headless lifecycle (plan §2.2 `shell/`): clean-exit and
/// startup markers, running-copy detection, the startup maintenance order
/// and the bounded idempotent shutdown sequence. No Tauri dependency; the
/// desktop shell wiring is Phase 9.
pub mod shell;

mod geom;
mod job;
mod sidecar;
/// Phase 1 spike backend (ADR-060). Public so `src-tauri/tests/` integration
/// tests can exercise the router and serve helpers in-process (plan §2.2).
pub mod spike;

/// Optional mimalloc global allocator (plan §3.6, benchmark-gated). Off by
/// default; enable with `--features mimalloc-alloc` only on a measured win.
#[cfg(feature = "mimalloc-alloc")]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Event emitted to the frontend when a window close needs confirmation.
/// Mirrored by the in-app close dialog in close-dialog.tsx.
const CLOSE_REQUEST_EVENT: &str = "rtwiki:close-request";

/// How long a close prompt may go unanswered before it is treated as lost and
/// the safe default (hide to tray) is applied. Prevents a dead close button.
const CLOSE_PROMPT_GRACE: Duration = Duration::from_secs(10);

/// Outcome of trying to claim the single outstanding close prompt.
enum ClosePromptClaim {
  Granted,
  /// A dialog is already up; this press is a duplicate.
  Duplicate,
  /// No state or a poisoned lock; fall back to the safe default.
  Unavailable,
}

use sidecar::CloseBehavior;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::process::Child;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewWindow};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

use crate::core::config::{resolve_runtime_paths, RuntimePaths, DEFAULT_HOST};
use crate::shell::backend::{
  BackendMode, BackendOptions, BackendStart, EmbeddedBackend, LISTENER_DRAIN_TIMEOUT,
};
use crate::shell::browser_mode::{loopback_url, should_open_browser};
use crate::shell::lifecycle::{Lifecycle, ShutdownOutcome};
use crate::shell::startup;

// Bounds for the shell's own log file (S3): a portable app must not slowly fill
// the drive. Mirrors SHELL_LOG_MAX_BYTES / SHELL_LOG_MAX_ROTATED_FILES in shared
// constants (Rust cannot import TypeScript, so these are mirrored deliberately).
const SHELL_LOG_MAX_BYTES: u64 = 512 * 1024;
const SHELL_LOG_MAX_ROTATED_FILES: usize = 3;
const SHELL_LOG_FILENAME: &str = "rtwiki-shell.log";

/// Event carrying a backend failure to the frontend. The old name was
/// `sidecar:error`; `src/web` has no listener for either name (checked), so
/// the rename is safe and the event now covers both process models.
const BACKEND_ERROR_EVENT: &str = "backend:error";
/// Event emitted when an owned backend exits unexpectedly.
const BACKEND_CRASHED_EVENT: &str = "backend:crashed";
/// Event emitted after an HTTP-requested shutdown (restore or /api/shutdown).
const BACKEND_STOPPED_EVENT: &str = "backend:stopped";

/// How long the quit path waits for a still-starting embedded backend before
/// giving up (its own thread then completes the shutdown when it finishes).
const BACKEND_STARTUP_QUIT_GRACE: Duration = Duration::from_secs(15);

/// A tiny file logger built on the existing `log` crate facade — no new
/// dependency. Writes one line per event to logs/rtwiki-shell.log with bounded
/// rotation so a long-running portable app cannot fill the drive.
struct ShellLogger {
  dir: Mutex<Option<PathBuf>>,
  current_size: Mutex<u64>,
}

/// Static logger instance: `log::set_logger` needs a `'static` reference, and
/// this avoids enabling the `alloc` feature of the `log` crate (no new deps).
static SHELL_LOGGER: ShellLogger = ShellLogger {
  dir: Mutex::new(None),
  current_size: Mutex::new(0),
};

fn shell_log_timestamp() -> String {
  let secs = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs())
    .unwrap_or(0);
  // Compact UTC-ish stamp; precision to the second is enough for a step trail.
  format!("{}", secs)
}

fn rotate_shell_logs(dir: &Path) {
  let base = dir.join(SHELL_LOG_FILENAME);
  for i in (1..SHELL_LOG_MAX_ROTATED_FILES).rev() {
    let from = base.with_extension(format!("log.{}", i));
    let to = base.with_extension(format!("log.{}", i + 1));
    if from.exists() {
      let _ = std::fs::rename(&from, &to);
    }
  }
  let first = base.with_extension("log.1");
  if base.exists() {
    let _ = std::fs::rename(&base, &first);
  }
}

impl log::Log for ShellLogger {
  fn enabled(&self, metadata: &log::Metadata) -> bool {
    metadata.level() <= log::Level::Info
  }

  fn log(&self, record: &log::Record) {
    if !self.enabled(record.metadata()) {
      return;
    }
    let Ok(dir_guard) = self.dir.lock() else {
      return;
    };
    let Some(dir) = dir_guard.as_ref() else {
      return;
    };
    let path = dir.join(SHELL_LOG_FILENAME);
    let line = format!(
      "{} [{}] {}\n",
      shell_log_timestamp(),
      record.level(),
      record.args()
    );
    let Ok(mut size) = self.current_size.lock() else {
      return;
    };
    let on_disk = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if on_disk + line.len() as u64 > SHELL_LOG_MAX_BYTES {
      rotate_shell_logs(dir);
      *size = 0;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
      if file.write_all(line.as_bytes()).is_ok() {
        *size += line.len() as u64;
      }
    }
  }

  fn flush(&self) {}
}

/// Installs the shell logger. Called once at the start of main, before any
/// plugin or setup work, so every bootstrap and graceful shutdown step is
/// recorded. `log_dir` is the executable-relative `logs/` directory.
fn init_shell_logger(log_dir: &Path) {
  let _ = std::fs::create_dir_all(log_dir);
  if let Ok(mut guard) = SHELL_LOGGER.dir.lock() {
    *guard = Some(log_dir.to_path_buf());
  }
  if log::set_logger(&SHELL_LOGGER).is_ok() {
    log::set_max_level(log::LevelFilter::Info);
  }
}

/// What the backend startup thread published for the rest of the shell.
#[derive(Clone)]
enum BackendEntry {
  /// The in-process Rust backend owns the listener.
  Running(Arc<EmbeddedBackend>),
  /// Another RTWiki already answers; this shell shows it but never owns,
  /// stops or restarts it.
  Borrowed { url: String },
  /// Startup failed; the message is already user-facing.
  Failed(String),
}

/// One-shot publication of the backend startup result with a condvar so the
/// quit path can wait for a start that is still in flight.
struct BackendSlot {
  entry: Mutex<Option<BackendEntry>>,
  ready: Condvar,
}

impl BackendSlot {
  fn new() -> Self {
    Self {
      entry: Mutex::new(None),
      ready: Condvar::new(),
    }
  }

  fn publish(&self, value: BackendEntry) {
    if let Ok(mut guard) = self.entry.lock() {
      *guard = Some(value);
      self.ready.notify_all();
    }
  }

  fn try_get(&self) -> Option<BackendEntry> {
    self
      .entry
      .lock()
      .ok()
      .and_then(|guard| guard.clone())
  }

  /// Waits up to `timeout` for the startup thread to publish. `None` means it
  /// was still starting (or the lock was poisoned).
  fn wait(&self, timeout: Duration) -> Option<BackendEntry> {
    let deadline = Instant::now() + timeout;
    let mut guard = self.entry.lock().ok()?;
    loop {
      if let Some(entry) = guard.as_ref() {
        return Some(entry.clone());
      }
      let now = Instant::now();
      if now >= deadline {
        return None;
      }
      let remaining = deadline - now;
      guard = match self.ready.wait_timeout(guard, remaining) {
        Ok((guard, _)) => guard,
        Err(poisoned) => poisoned.into_inner().0,
      };
    }
  }
}

/// Shared shell state stored in Tauri's managed state.
struct ShellState {
  /// Executable-relative portable paths (same source the backend uses).
  paths: RuntimePaths,
  /// Which process model hosts the HTTP backend.
  backend_mode: BackendMode,
  /// Startup result, filled by the backend thread.
  backend: Arc<BackendSlot>,
  port: Mutex<u16>,
  /// True only when this shell spawned the current server. A borrowed server
  /// (one already answering at startup, e.g. from browser mode) is never owned,
  /// never stopped, and never restarted by this shell.
  owns_server: Mutex<bool>,
  /// The Job Object that ties an owned sidecar to this shell. Held for the
  /// process lifetime; dropping it at exit is what kills the server.
  job: Mutex<Option<job::SidecarJob>>,
  child: Mutex<Option<Child>>,
  quitting: Mutex<bool>,
  last_geometry_save: Mutex<Instant>,
  /// Set by the in-app close dialog on mount; without a listener, emitting a
  /// close request would show nothing and leave the press unanswered.
  close_prompt_ready: AtomicBool,
  /// Timestamp of an outstanding close prompt, used to ignore duplicate presses
  /// and to expire a prompt that never reached a listener.
  close_prompt_open: Mutex<Option<Instant>>,
  /// Guards the one-time reveal of the main window after the app page loads.
  window_revealed: AtomicBool,
  /// Last-known close behavior, used as fallback when the DB read fails.
  close_behavior: Mutex<CloseBehavior>,
  /// Makes graceful shutdown idempotent across window close, menu quit, restart
  /// and system shutdown (ExitRequested).
  shutdown_done: AtomicBool,
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
  app.get_webview_window("main")
}

fn shell_port(app: &AppHandle) -> u16 {
  app
    .try_state::<ShellState>()
    .and_then(|s| s.port.lock().ok().map(|guard| *guard))
    .unwrap_or(sidecar::DEFAULT_PORT)
}

fn show_main(app: &AppHandle) {
  if let Some(window) = main_window(app) {
    let _ = window.show();
    let _ = window.set_focus();
  }
}

/// Reveals the main window exactly once, after the real app page has loaded.
/// The frontend's `app_ready` command calls this; the atomic guard makes
/// repeated calls no-ops.
fn reveal_main_window(app: &AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  if state
    .window_revealed
    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
    .is_err()
  {
    return;
  }
  show_main(app);
}

fn save_geometry(app: &AppHandle) {
  if let (Some(window), Some(state)) = (main_window(app), app.try_state::<ShellState>()) {
    geom::save_current(&state.paths.exe_dir, &window);
  }
}

/// Persist geometry on move/resize, throttled so a drag does not write the file
/// on every event. Close/quit remain the authoritative, unthrottled final write.
fn maybe_save_geometry(app: &AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let Ok(mut last) = state.last_geometry_save.lock() else {
    return;
  };
  let now = Instant::now();
  if now.duration_since(*last) < geom::SAVE_THROTTLE {
    return;
  }
  if let Some(window) = main_window(app) {
    geom::save_current(&state.paths.exe_dir, &window);
  }
  *last = now;
}

/// Safely take the child process out of state (if any) and return it.
/// This recovers from poisoned locks idiomatically.
fn take_child_from_state(state: &ShellState) -> Option<Child> {
  state.child.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Safely set the quitting flag to true.
fn set_quitting(state: &ShellState) {
  *state.quitting.lock().unwrap_or_else(|e| e.into_inner()) = true;
}

/// Emit an event to the frontend and log the message.
/// The frontend may listen for `backend:error` to show actionable UI.
fn report_error(app: &AppHandle, message: &str) {
  log::error!("{}", message);
  // Tauri 2 uses `emit` instead of the deprecated `emit_all`
  let _ = app.emit(BACKEND_ERROR_EVENT, message.to_string());
}

/// Attempt to gracefully shutdown a child process; return Result to caller.
/// `shutdown_sidecar` already force-kills on budget expiry, so a false result
/// is reported but needs no second kill here.
fn try_shutdown_child(child: &mut Child, port: u16) -> Result<(), String> {
  match sidecar::shutdown_sidecar(child, port) {
    true => Ok(()),
    false => Err("Server did not exit within budget; it was force-stopped.".to_string()),
  }
}

/// Graceful shutdown, shared by every normal close path: window close, quit
/// menu and system shutdown (ExitRequested). Idempotent — the first caller wins.
///
/// Embedded backend (default): waits for a startup still in flight, then runs
/// the Phase 8 [`Lifecycle`] sequence (listener drain → full save → database
/// close → marker removal → logger close). Sidecar rollback mode keeps the
/// previous ownership story: the Job Object ties the child to this shell and a
/// borrowed server is never touched.
fn graceful_shutdown(app: &AppHandle, reason: &str) {
  let Some(state) = app.try_state::<ShellState>() else {
    log::warn!("Graceful shutdown ({reason}) with no shell state");
    return;
  };
  if state
    .shutdown_done
    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
    .is_err()
  {
    return;
  }
  log::info!("Graceful shutdown started ({reason})");
  set_quitting(&state);

  // Best-effort window position. Never blocks close (bounded DB timeout).
  save_geometry(app);
  log::info!("Graceful shutdown: window position saved");

  if state.backend_mode.uses_sidecar() {
    let owns = state.owns_server.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if owns {
      let port = *state.port.lock().unwrap_or_else(|e| e.into_inner());
      let child = take_child_from_state(&state);
      if let Some(mut child) = child {
        if let Err(e) = try_shutdown_child(&mut child, port) {
          report_error(app, &e);
        }
      } else {
        log::warn!("Owned server has no child handle; relying on the Job Object to stop it");
      }
      log::info!("Graceful shutdown: owned server stopped");
    } else {
      log::info!("Graceful shutdown: using a borrowed server; leaving it running");
    }
    log::info!("Graceful shutdown complete ({reason})");
    return;
  }

  match state.backend.wait(BACKEND_STARTUP_QUIT_GRACE) {
    Some(BackendEntry::Running(backend)) => {
      let outcome = tauri::async_runtime::block_on(
        backend.shutdown(Lifecycle::default_shutdown_deadline()),
      );
      match outcome {
        ShutdownOutcome::Ok { full_save_ok } => {
          log::info!("Graceful shutdown: embedded backend stopped (full save: {full_save_ok:?})");
        }
        ShutdownOutcome::Failed {
          stage,
          error,
          full_save_ok,
        } => {
          log::error!(
            "Graceful shutdown: embedded backend failed at {stage:?}: {error} (full save: {full_save_ok:?})"
          );
        }
      }
    }
    Some(BackendEntry::Borrowed { url }) => {
      log::info!("Graceful shutdown: using a borrowed server at {url}; leaving it running");
    }
    Some(BackendEntry::Failed(message)) => {
      log::warn!("Graceful shutdown: the embedded backend did not start: {message}");
    }
    None => {
      log::warn!(
        "Graceful shutdown: the embedded backend was still starting; its thread completes the shutdown"
      );
    }
  }
  log::info!("Graceful shutdown complete ({reason})");
}

fn quit_app(app: &AppHandle) {
  graceful_shutdown(app, "quit");
  app.exit(0);
}

/// Show a blocking fatal dialog on the main thread and exit.
/// Use sparingly; prefer `report_error` so the UI can present actions.
fn fatal(app: &AppHandle, message: String) -> ! {
  let handle = app.clone();
  if handle
    .clone()
    .run_on_main_thread(move || {
      handle
        .dialog()
        .message(message)
        .title("RTWiki")
        .kind(MessageDialogKind::Error)
        .blocking_show();
      // Graceful exit only after the user has dismissed the dialog.
      handle.exit(1);
    })
    .is_err()
  {
    // The main thread is gone, so no dialog can be shown.
    std::process::exit(1);
  }
  // The main-thread closure owns shutdown. Park this worker so the process
  // stays alive until the dialog is dismissed and exit is processed. A timed
  // process::exit here would kill the dialog before it could be read.
  loop {
    std::thread::park();
  }
}

fn autostart_enabled(app: &AppHandle) -> bool {
  app.autolaunch().is_enabled().unwrap_or(false)
}

fn build_tray_menu(app: &AppHandle, autostart_on: bool) -> tauri::Result<Menu<tauri::Wry>> {
  let open = MenuItem::with_id(app, "open", "Open RTWiki", true, None::<&str>)?;
  let browser = MenuItem::with_id(app, "browser", "Open in Browser", true, None::<&str>)?;
  let auto_label = if autostart_on { "✓ Start with Windows" } else { "Start with Windows" };
  let auto = MenuItem::with_id(app, "autostart", auto_label, true, None::<&str>)?;
  let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
  Menu::with_items(app, &[&open, &browser, &PredefinedMenuItem::separator(app)?, &auto, &PredefinedMenuItem::separator(app)?, &quit])
}

fn toggle_autostart(app: &AppHandle) {
  let launcher = app.autolaunch();
  let currently_on = launcher.is_enabled().unwrap_or(false);
  let changed = if currently_on { launcher.disable().is_ok() } else { launcher.enable().is_ok() };
  if changed {
    if let (Some(tray), Ok(menu)) = (app.tray_by_id("rtwiki-tray"), build_tray_menu(app, !currently_on)) {
      let _ = tray.set_menu(Some(menu));
    }
  }
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
  match event.id.as_ref() {
    "open" => show_main(app),
    "browser" => sidecar::open_in_browser(shell_port(app)),
    "autostart" => toggle_autostart(app),
    "quit" => quit_app(app),
    _ => {},
  }
}

/// Spawns a server this shell owns, puts it in the Job Object, records it in
/// state, and waits for health. Returns true on success. The caller must have
/// established that no server is already answering (a borrowed server is never
/// replaced).
fn spawn_owned_server(app: &AppHandle, port: u16) -> bool {
  let exe_dir = match app.try_state::<ShellState>() {
    Some(state) => state.paths.exe_dir.clone(),
    None => return false,
  };
  match sidecar::spawn_sidecar(&exe_dir, port) {
    Ok(mut child) => {
      // Wait for health while ALSO watching our child. If the child exits at
      // any point (e.g. the port was taken by a server the fast probe missed),
      // fall back to borrowed mode instead of waiting the full boot timeout or
      // claiming ownership of a server we did not start.
      let started = Instant::now();
      let deadline = started + sidecar::boot_timeout();
      let mut child_exited = false;
      let mut healthy = false;
      loop {
        if let Ok(Some(_)) = child.try_wait() { child_exited = true; break; }
        if sidecar::health_ok(port) { healthy = true; break; }
        if Instant::now() >= deadline { break; }
        std::thread::sleep(Duration::from_millis(10));
      }

      if child_exited {
        // Our server died. If another server is answering, borrow it; otherwise
        // fail with a clear message. Never hang hidden waiting for health.
        if sidecar::health_ok(port) {
          if let Some(state) = app.try_state::<ShellState>() {
            if let Ok(mut guard) = state.owns_server.lock() { *guard = false; }
          }
          log::info!("Spawned server exited (port in use); using the existing server on port {port} without owning it");
          return true;
        }
        report_error(app, "The server exited and no existing server is answering. Check logs/rtwiki.log.");
        return false;
      }
      if !healthy {
        report_error(app, "The server did not become healthy in time. Check logs/rtwiki.log.");
        return false;
      }

      // Our child is alive and healthy: tie it to this shell via the Job Object.
      let job = job::SidecarJob::create();
      let assigned = job.as_ref().map(|j| j.assign(child.id())).unwrap_or(false);
      if let Some(state) = app.try_state::<ShellState>() {
        if let Ok(mut guard) = state.job.lock() { *guard = job; }
        if let Ok(mut guard) = state.child.lock() { *guard = Some(child); }
        if let Ok(mut guard) = state.port.lock() { *guard = port; }
        if let Ok(mut guard) = state.owns_server.lock() { *guard = true; }
      }
      if !assigned {
        log::warn!("Could not assign the server to the Job Object; OS-level kill-on-exit is unavailable");
      } else {
        log::info!("Server assigned to the shell's Job Object");
      }
      true
    }
    Err(err) => {
      report_error(app, &format!("Failed to spawn sidecar: {err}"));
      false
    }
  }
}

/// Minimal crash detection: if the server this shell owns exits unexpectedly
/// (not during shutdown or restart), emit an event so the UI can show a clear
/// message with a Restart button. No respawn, no flags — the user decides.
fn watch_owned_server(app: AppHandle) {
  loop {
    std::thread::sleep(Duration::from_secs(1));
    let state = match app.try_state::<ShellState>() { Some(s) => s, None => break };
    let quitting = state.quitting.lock().ok().map(|g| *g).unwrap_or(true);
    if quitting { break; }
    let owns = state.owns_server.lock().ok().map(|g| *g).unwrap_or(false);
    if !owns { break; }
    let exited = match state.child.lock() {
      Ok(mut guard) => match guard.as_mut() {
        Some(child) => matches!(child.try_wait(), Ok(Some(_))),
        None => false,
      },
      Err(_) => false,
    };
    if exited {
      log::warn!("Owned server exited unexpectedly; notifying the UI");
      let _ = app.emit(BACKEND_CRASHED_EVENT, ());
      break;
    }
  }
}

/// Starts (or borrows) the backend. Runs in parallel with WebView2 window
/// creation so the slow window engine and the backend boot overlap. Never shows
/// a dialog: on failure it logs (and the slot carries the message), and
/// `navigate_and_reveal` (which runs after the window exists) shows a clear
/// message instead of leaving a hidden window.
fn start_server(app: AppHandle) {
  let mode = app
    .try_state::<ShellState>()
    .map(|state| state.backend_mode)
    .unwrap_or(BackendMode::Embedded);
  if mode.uses_sidecar() {
    start_sidecar_server(app);
  } else {
    start_embedded_backend(app);
  }
}

/// Starts the embedded Rust backend on a worker thread and publishes it into
/// the shell's [`BackendSlot`]. The Tauri window is created meanwhile; nothing
/// is navigated until `/health` answers (or a failure is known).
fn start_embedded_backend(app: AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let paths = state.paths.clone();
  let port = state.port.lock().ok().map(|guard| *guard).unwrap_or(sidecar::DEFAULT_PORT);
  drop(state);

  std::thread::spawn(move || {
    let options = BackendOptions {
      host: DEFAULT_HOST.to_string(),
      port,
      schedule_check_interval: None,
      schedule_kickoff: None,
    };
    let result = tauri::async_runtime::block_on(shell::backend::start_backend(&paths, options));
    let entry = match result {
      Ok(BackendStart::Running(backend)) => {
        log::info!("Embedded Rust backend listening on {}", backend.url());
        BackendEntry::Running(backend)
      }
      Ok(BackendStart::ExistingInstance { url }) => {
        log::info!("Using an existing RTWiki server at {url}; this shell does not own it");
        BackendEntry::Borrowed { url }
      }
      Err(err) => {
        let message = err.to_string();
        report_error(&app, &message);
        BackendEntry::Failed(message)
      }
    };

    // A quit that raced the startup: complete the shutdown here instead of
    // leaving the database open until process exit.
    let quitting = app
      .try_state::<ShellState>()
      .map(|state| *state.quitting.lock().unwrap_or_else(|e| e.into_inner()))
      .unwrap_or(true);
    if quitting {
      if let BackendEntry::Running(backend) = &entry {
        log::info!("Backend finished starting while quitting; shutting it down");
        let _ = tauri::async_runtime::block_on(
          backend.shutdown(Lifecycle::default_shutdown_deadline()),
        );
      }
      return;
    }

    if let Some(state) = app.try_state::<ShellState>() {
      if let BackendEntry::Running(backend) = &entry {
        if let Ok(mut guard) = state.port.lock() {
          *guard = backend.current_port();
        }
        watch_embedded_shutdown(app.clone(), backend.clone());
      }
      state.backend.publish(entry);
    }
  });
}

/// Watches the HTTP shutdown signal (set by `POST /api/shutdown` or a
/// successful restore) and runs the bounded shutdown sequence.
///
/// The shutdown itself is handed to a plain thread: the listener drain waits
/// synchronously for the serve task, which must never be starved of runtime
/// workers. The app stays open afterwards (the restore UI tells the user to
/// reopen RTWiki), exactly as the sidecar model left the shell running when its
/// child exited.
fn watch_embedded_shutdown(app: AppHandle, backend: Arc<EmbeddedBackend>) {
  let signal = backend.shutdown_signal();
  tauri::async_runtime::spawn(async move {
    signal.cancelled().await;
    log::info!("Backend shutdown requested through the HTTP API");
    std::thread::spawn(move || {
      let outcome = tauri::async_runtime::block_on(
        backend.shutdown(Lifecycle::default_shutdown_deadline()),
      );
      match outcome {
        ShutdownOutcome::Ok { full_save_ok } => {
          log::info!("Backend stopped after the HTTP request (full save: {full_save_ok:?})");
        }
        ShutdownOutcome::Failed {
          stage,
          error,
          full_save_ok,
        } => {
          log::error!(
            "Backend shutdown after the HTTP request failed at {stage:?}: {error} (full save: {full_save_ok:?})"
          );
        }
      }
      let _ = app.emit(BACKEND_STOPPED_EVENT, ());
    });
  });
}

/// Previous process model (rollback path): start or borrow `RTWikiServer.exe`.
fn start_sidecar_server(app: AppHandle) {
  let (exe_dir, port) = match app.try_state::<ShellState>() {
    Some(state) => (state.paths.exe_dir.clone(), state.port.lock().ok().map(|g| *g).unwrap_or(sidecar::DEFAULT_PORT)),
    None => return,
  };

  // The borrowed-server check MUST happen before starting a new server: if a
  // server is already answering (e.g. browser mode), use it but never own,
  // stop, or restart it.
  if sidecar::health_ok(port) {
    log::info!("Using an existing server on port {port}; this shell does not own it");
    if let Some(state) = app.try_state::<ShellState>() {
      if let Ok(mut guard) = state.owns_server.lock() { *guard = false; }
    }
  } else {
    if !exe_dir.join(sidecar::SIDECAR_FILENAME).exists() {
      log::error!("{} was not found beside the application", sidecar::SIDECAR_FILENAME);
      return;
    }
    if !spawn_owned_server(&app, port) {
      log::error!("The RTWiki server did not start in time");
      return;
    }
    let handle = app.clone();
    std::thread::spawn(move || watch_owned_server(handle));
  }
}

/// Reads the selected process model from shell state (embedded when absent).
fn shell_backend_mode(app: &AppHandle) -> BackendMode {
  app
    .try_state::<ShellState>()
    .map(|state| state.backend_mode)
    .unwrap_or(BackendMode::Embedded)
}

/// The published backend startup result, if it has finished.
fn backend_entry(app: &AppHandle) -> Option<BackendEntry> {
  app
    .try_state::<ShellState>()
    .and_then(|state| state.backend.try_get())
}

/// Waits until the backend is really serving. In embedded mode the startup
/// slot is authoritative first (so a foreign app answering on the port is
/// never mistaken for RTWiki, and a real failure ends the wait immediately);
/// sidecar mode keeps the original `/health`-only poll.
fn wait_for_backend_ready(app: &AppHandle, port: u16, timeout: Duration) -> Result<(), String> {
  let embedded = !shell_backend_mode(app).uses_sidecar();
  let deadline = Instant::now() + timeout;
  loop {
    if embedded {
      match backend_entry(app) {
        Some(BackendEntry::Failed(message)) => return Err(message),
        Some(BackendEntry::Running(_)) | Some(BackendEntry::Borrowed { .. }) => {
          if sidecar::health_ok(port) {
            return Ok(());
          }
        }
        None => {}
      }
    } else if sidecar::health_ok(port) {
      return Ok(());
    }
    if Instant::now() >= deadline {
      return Err(
        "The RTWiki server did not start in time.\n\nCheck logs/rtwiki.log for details, then try again."
          .to_string(),
      );
    }
    std::thread::sleep(Duration::from_millis(50));
  }
}

/// Navigates the window to the app once the server is healthy and reveals it
/// only after the frontend confirms it rendered. Runs after the window exists.
fn navigate_and_reveal(app: AppHandle, browser_mode: bool, no_open: bool) {
  let port = shell_port(&app);
  // If the server never became healthy, show a clear message now that a window
  // exists — never leave the window hidden with no explanation.
  if let Err(message) = wait_for_backend_ready(&app, port, Duration::from_secs(10)) {
    fatal(&app, message);
  }

  let ui_app = app.clone();
  let _ = app.run_on_main_thread(move || {
    if browser_mode {
      if should_open_browser(browser_mode, no_open) {
        sidecar::open_in_browser(shell_port(&ui_app));
      } else {
        log::info!("Browser mode with --no-open: not opening the system browser");
      }
      return;
    }
    if let Some(window) = ui_app.get_webview_window("main") {
      if let Some(state) = ui_app.try_state::<ShellState>() {
        if let Some(saved) = geom::load(&state.paths.exe_dir) { geom::apply(&window, &saved); }
      }
      // The server is healthy now. Navigate to the real app; the window stays
      // hidden until the page-load handler confirms the app finished loading.
      let url: tauri::Url = match sidecar::base_url(shell_port(&ui_app)).parse() {
        Ok(url) => url,
        Err(err) => {
          log::error!("Invalid server URL: {err}");
          return;
        }
      };
      if let Err(err) = window.navigate(url) {
        log::error!("Failed to navigate to the app: {err}");
      }
    }
  });
  // Fallback for the case where the frontend never calls `app_ready` (e.g. a
  // webview issue). Unlike the old unconditional 5s timer, this only reveals
  // once the server is confirmed healthy — so a connection-refused error page
  // can never be shown. It retries navigation briefly if the server is not yet
  // answering, then gives up with a clear log rather than showing an error.
  let fallback_app = app.clone();
  let fallback_port = shell_port(&app);
  std::thread::spawn(move || {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(500));
      if sidecar::health_ok(fallback_port) {
        // Server is healthy; if the frontend mounted it will have called
        // app_ready already. Reveal now as the bounded fallback.
        reveal_main_window(&fallback_app);
        return;
      }
    }
    log::warn!("Server never became healthy; leaving the window hidden rather than showing a connection error");
  });
}

/// Tauri invoke command: read current close behaviour from the settings table.
/// Called by the JS `<WindowChrome>` component on every close-button press so
/// the behaviour always reflects the latest Settings selection without restart.
#[tauri::command]
fn get_close_behavior(app: AppHandle) -> String {
  let (exe_dir, remembered) = match app.try_state::<ShellState>() {
    Some(state) => (
      state.paths.exe_dir.clone(),
      state.close_behavior.lock().ok().map(|g| *g).unwrap_or(sidecar::CloseBehavior::Ask),
    ),
    None => (PathBuf::new(), sidecar::CloseBehavior::Ask),
  };
  let behavior = sidecar::close_behavior(&exe_dir, remembered);
  if let Some(state) = app.try_state::<ShellState>() {
    if let Ok(mut guard) = state.close_behavior.lock() {
      *guard = behavior;
    }
  }
  match behavior {
    sidecar::CloseBehavior::Minimize => "minimize".to_string(),
    sidecar::CloseBehavior::Quit    => "quit".to_string(),
    sidecar::CloseBehavior::Ask     => "ask".to_string(),
  }
}

/// Restarts the backend this shell owns on a new port. The frontend calls this
/// directly instead of writing a flag file. Guarded two ways: the port must be
/// a valid user port, and the shell must actually own the current server (a
/// borrowed server cannot be restarted). The capability system restricts this
/// command to the app's own loopback origin, so no window parameter is needed.
///
/// Embedded mode rebinds the Axum listener in place (no process restart, the
/// database stays open) and navigates the window to the new origin. On failure
/// the old port is rebound and the error says where RTWiki is still reachable.
#[tauri::command]
fn restart_server(app: AppHandle, port: u16) -> Result<(), String> {
  log::info!("restart_server invoked for port {port}");
  if !(1024..=65535).contains(&port) {
    return Err("Port must be between 1024 and 65535".to_string());
  }
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  if state.backend_mode.uses_sidecar() {
    drop(state);
    return restart_sidecar_server(&app, port);
  }
  let entry = state
    .backend
    .wait(Duration::from_secs(10))
    .ok_or_else(|| "The RTWiki server is still starting".to_string())?;
  drop(state);
  match entry {
    BackendEntry::Running(backend) => {
      let bound = tauri::async_runtime::block_on(
        backend.restart_on_port(port, LISTENER_DRAIN_TIMEOUT),
      )
      .map_err(|err| err.to_string())?;
      if let Some(state) = app.try_state::<ShellState>() {
        if let Ok(mut guard) = state.port.lock() {
          *guard = bound;
        }
      }
      // Reload the WebView on the new origin. The frontend also navigates
      // after its own health check; doing it here covers a frontend that did
      // not, and both target the same URL.
      if let Some(window) = main_window(&app) {
        match loopback_url(bound).parse() {
          Ok(url) => {
            if let Err(err) = window.navigate(url) {
              log::error!("Failed to navigate to the restarted server: {err}");
            }
          }
          Err(err) => log::error!("Invalid restarted server URL: {err}"),
        }
      }
      Ok(())
    }
    BackendEntry::Borrowed { .. } => {
      Err("This server was started elsewhere and cannot be restarted here".to_string())
    }
    BackendEntry::Failed(message) => Err(format!("The RTWiki server is not running: {message}")),
  }
}

/// Rollback path: stop the owned sidecar and spawn a replacement on `port`.
fn restart_sidecar_server(app: &AppHandle, port: u16) -> Result<(), String> {
  let state = app
    .try_state::<ShellState>()
    .ok_or_else(|| "Shell state unavailable".to_string())?;
  let owns = *state.owns_server.lock().map_err(|e| e.to_string())?;
  if !owns {
    return Err("This server was started elsewhere and cannot be restarted here".to_string());
  }

  // Stop the current owned server within a bounded budget.
  let old_port = *state.port.lock().map_err(|e| e.to_string())?;
  if let Some(mut child) = take_child_from_state(&state) {
    let _ = sidecar::shutdown_sidecar(&mut child, old_port);
  }
  *state.owns_server.lock().map_err(|e| e.to_string())? = false;

  // Spawn the replacement on the new port and re-establish ownership.
  if !spawn_owned_server(app, port) {
    return Err("The server did not become healthy on the new port".to_string());
  }
  log::info!("Server restarted on port {port}");
  Ok(())
}

/// Called by the frontend once React has actually mounted and rendered. This
/// is the authoritative "the app is on screen" signal: WebView2 fires
/// `PageLoadEvent::Finished` even for an `ERR_CONNECTION_REFUSED` error page,
/// so revealing on that event showed a connection-error flash during boot. The
/// frontend only reaches this call when the real SPA rendered, so the window is
/// revealed only when there is something real to show.
#[tauri::command]
fn app_ready(app: AppHandle) {
  log::info!("app_ready invoked");
  reveal_main_window(&app);
}

/// Called by the in-app close dialog on mount. Proves a listener exists and
/// clears any prompt flag left behind by a webview reload, so a close press is
/// never emitted into the void. Mirrors Codeg's close-prompt handshake.
#[tauri::command]
fn close_dialog_ready(app: AppHandle) {
  log::info!("close_dialog_ready invoked");
  if let Some(state) = app.try_state::<ShellState>() {
    state.close_prompt_ready.store(true, Ordering::Release);
    if let Ok(mut guard) = state.close_prompt_open.lock() {
      *guard = None;
    }
  }
}

/// Resolves an outstanding close prompt. Releases the prompt flag first so a
/// persistence failure can never wedge the close button, then carries out the
/// chosen action. `action` is "minimize", "quit" or "cancel".
#[tauri::command]
fn resolve_close_request(app: AppHandle, action: String) {
  if let Some(state) = app.try_state::<ShellState>() {
    if let Ok(mut guard) = state.close_prompt_open.lock() {
      *guard = None;
    }
  }
  match action.as_str() {
    "minimize" => {
      save_geometry(&app);
      if let Some(window) = main_window(&app) {
        let _ = window.hide();
      }
    }
    "quit" => quit_app(&app),
    _ => {}
  }
}

pub fn run() {
  // CLI flags (clap derive). Unknown args fall back to defaults instead of
  // failing startup: the shell must keep launching exactly as before (the
  // single-instance callback and `--browser` handling read raw args).
  let cli = spike::Cli::try_parse_or_default();
  let browser_arg = cli.browser || std::env::args().any(|a| a == "--browser");
  let no_open_arg = cli.no_open || std::env::args().any(|a| a == "--no-open");
  let port_override = cli.port;

  // Executable-relative portable paths: the same source the embedded backend
  // uses, never the current working directory (ADR-005).
  let runtime_paths = resolve_runtime_paths().unwrap_or_else(|err| {
    let exe_dir = std::env::current_exe()
      .ok()
      .and_then(|p| p.parent().map(PathBuf::from))
      .unwrap_or_default();
    eprintln!("RTWiki: {err}; falling back to executable-relative paths");
    RuntimePaths::from_base(&exe_dir, true)
  });

  // Install the bounded shell logger before any plugin or setup work so every
  // bootstrap (startup sequence) and graceful shutdown step is recorded.
  init_shell_logger(&runtime_paths.log_dir);
  log::info!("RTWiki shell starting");

  let setup_paths = runtime_paths.clone();

  tauri::Builder::default()
    .plugin(tauri_plugin_single_instance::init(
      |app: &AppHandle, args: Vec<String>, _cwd: String| {
        // Second launch: the plugin keeps one process, so this runs in the
        // first instance. It focuses/opens the already-running backend.
        if args.iter().any(|a| a == "--browser") && !args.iter().any(|a| a == "--no-open") {
          sidecar::open_in_browser(shell_port(app));
        }
        show_main(app);
      },
    ))
    .plugin(tauri_plugin_autostart::init(
      tauri_plugin_autostart::MacosLauncher::LaunchAgent,
      None,
    ))
    .plugin(tauri_plugin_notification::init())
    .plugin(tauri_plugin_dialog::init())
    .on_menu_event(|app, event| on_menu(app, event))
    // Register the close-behaviour command so the frontend chrome can read
    // it fresh on every click (no restart needed).
    .invoke_handler(tauri::generate_handler![
      get_close_behavior,
      close_dialog_ready,
      resolve_close_request,
      app_ready,
      restart_server,
    ])
    .setup(move |app| {
      let paths = setup_paths.clone();
      let browser_mode = browser_arg;
      let no_open = no_open_arg;
      // The listening port and close behavior are Settings-managed (SQLite
      // settings table). The port is probed read-only before the managed
      // database is opened (`probePort`, `bootstrap.ts:235-262`), so a busy or
      // missing DB can never block startup.
      let port = startup::probe_port(&paths.data_dir, port_override);
      let remembered_behavior =
        sidecar::close_behavior(&paths.exe_dir, sidecar::CloseBehavior::Ask);
      app.manage(ShellState {
        paths: paths.clone(),
        backend_mode: BackendMode::from_env(),
        backend: Arc::new(BackendSlot::new()),
        port: Mutex::new(port),
        owns_server: Mutex::new(false),
        job: Mutex::new(None),
        child: Mutex::new(None),
        quitting: Mutex::new(false),
        // Allow the first move/resize event to save immediately.
        last_geometry_save: Mutex::new(Instant::now() - geom::SAVE_THROTTLE),
        close_prompt_ready: AtomicBool::new(false),
        close_prompt_open: Mutex::new(None),
        window_revealed: AtomicBool::new(false),
        close_behavior: Mutex::new(remembered_behavior),
        shutdown_done: AtomicBool::new(false),
      });
      log::info!(
        "Backend mode: {:?} (port {port})",
        app.state::<ShellState>().backend_mode
      );

      // Tray first so Quit is always reachable, even during a slow boot.
      let menu = build_tray_menu(app.handle(), autostart_enabled(app.handle()))?;
      let mut tray = TrayIconBuilder::with_id("rtwiki-tray")
        .tooltip("RTWiki")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
          if let TrayIconEvent::Click {
            button,
            button_state,
            ..
          } = event
          {
            if button == MouseButton::Left && button_state == MouseButtonState::Up {
              show_main(tray.app_handle());
            }
          }
        });
      if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
      }
      tray.build(app)?;

      // Start the backend NOW, in parallel with the slow WebView2 window
      // creation below, so the window engine and the backend boot overlap.
      // Embedded mode starts the in-process Rust backend; sidecar mode keeps
      // the previous spawn/borrow logic unchanged.
      let server_app = app.handle().clone();
      std::thread::spawn(move || start_server(server_app));

      if !browser_mode {
        // Created hidden on the bundled placeholder page. The loopback URL is
        // navigated to only after /health answers, so WebView2 never renders a
        // connection-error page during the backend's boot gap.
        let builder = tauri::WebviewWindowBuilder::new(
          app,
          "main",
          tauri::WebviewUrl::default(),
        )
        .title("RTWiki")
        .inner_size(1280.0, 860.0)
        .min_inner_size(800.0, 600.0)
        .visible(false)
        // The webview may only show the loopback app origin; any other
        // navigation is cancelled so web content cannot steer the window.
        .on_navigation(|url| {
          let scheme_ok = url.scheme() == "http";
          let host_ok = matches!(url.host_str(), Some("127.0.0.1") | Some("tauri.localhost"));
          scheme_ok && host_ok
        });
        // Reveal is driven by the frontend's `app_ready` command, not by
        // PageLoadEvent::Finished: WebView2 fires Finished even for an
        // ERR_CONNECTION_REFUSED error page, which caused a connection-error
        // flash during boot. The frontend calls app_ready only once React has
        // actually rendered.

        // Strip the native title bar on Windows so the frontend renders its
        // own chrome (custom tab strip + window controls in window-chrome.tsx).
        #[cfg(target_os = "windows")]
        let builder = builder.decorations(false);

        let window = builder.build()?;

        // Safety-net close handler: fires whenever win.close() is called
        // (including from the JS chrome component). Reads fresh behaviour
        // so Settings changes apply immediately without restart.
        let win = window.clone();
        window.on_window_event(move |event| {
          match event {
            tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
              maybe_save_geometry(win.app_handle());
            }
            tauri::WindowEvent::CloseRequested { api, .. } => {
              let app = win.app_handle();
              let (exe_dir, remembered) = match app.try_state::<ShellState>() {
                Some(state) => (
                  state.paths.exe_dir.clone(),
                  state.close_behavior.lock().ok().map(|g| *g).unwrap_or(sidecar::CloseBehavior::Ask),
                ),
                None => (PathBuf::new(), sidecar::CloseBehavior::Ask),
              };
              let behavior = sidecar::close_behavior(&exe_dir, remembered);
              if let Some(state) = app.try_state::<ShellState>() {
                if let Ok(mut guard) = state.close_behavior.lock() {
                  *guard = behavior;
                }
              }

              match behavior {
                sidecar::CloseBehavior::Minimize => {
                  api.prevent_close();
                  geom::save_current(&exe_dir, &win);
                  let _ = win.hide();
                }
                sidecar::CloseBehavior::Quit => {
                  api.prevent_close();
                  quit_app(app);
                }
                sidecar::CloseBehavior::Ask => {
                  api.prevent_close();
                  let state = app.try_state::<ShellState>();
                  let ready = state
                    .as_ref()
                    .map(|s| s.close_prompt_ready.load(Ordering::Acquire))
                    .unwrap_or(false);
                  // Claim the prompt: a second press while a dialog is up is a
                  // duplicate; an unanswered prompt past the grace is lost.
                  let claim = if let Some(s) = state.as_ref() {
                    match s.close_prompt_open.lock() {
                      Ok(mut guard) => {
                        if guard.map(|at| at.elapsed() < CLOSE_PROMPT_GRACE).unwrap_or(false) {
                          ClosePromptClaim::Duplicate
                        } else {
                          *guard = Some(Instant::now());
                          ClosePromptClaim::Granted
                        }
                      }
                      Err(_) => ClosePromptClaim::Unavailable,
                    }
                  } else {
                    ClosePromptClaim::Unavailable
                  };
                  match claim {
                    ClosePromptClaim::Duplicate => {} // a dialog is already open
                    ClosePromptClaim::Granted if ready && app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() => {
                      // The in-app dialog owns this press and will resolve it.
                    }
                    ClosePromptClaim::Granted => {
                      // The readiness handshake has not completed yet (the
                      // dialog mounts after the page loads). Retry briefly
                      // instead of silently hiding to tray, so a click during
                      // boot still shows the dialog.
                      let retry_app = app.clone();
                      let retry_win = win.clone();
                      let retry_dir = exe_dir.clone();
                      std::thread::spawn(move || {
                        let deadline = Instant::now() + Duration::from_millis(1500);
                        loop {
                          let is_ready = retry_app
                            .try_state::<ShellState>()
                            .map(|s| s.close_prompt_ready.load(Ordering::Acquire))
                            .unwrap_or(false);
                          if is_ready && retry_app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() {
                            log::info!("Close dialog handshake completed on retry");
                            return;
                          }
                          if Instant::now() >= deadline {
                            break;
                          }
                          std::thread::sleep(Duration::from_millis(50));
                        }
                        // Still no listener: log the failure and apply the safe
                        // default rather than failing silently.
                        log::warn!("Close dialog handshake failed; hiding to tray");
                        geom::save_current(&retry_dir, &retry_win);
                        let _ = retry_win.hide();
                      });
                    }
                    ClosePromptClaim::Unavailable => {
                      geom::save_current(&exe_dir, &win);
                      let _ = win.hide();
                    }
                  }
                }
              }
            }
            _ => {}
          }
        });
      }

      let handle = app.handle().clone();
      std::thread::spawn(move || navigate_and_reveal(handle, browser_mode, no_open));
      Ok(())
    })
    .build(tauri::generate_context!())
    .expect("RTWiki failed to build")
    .run(|app, event| {
      match event {
        RunEvent::ExitRequested { .. } => {
          // Covers system shutdown and any exit path that did not go through
          // quit_app (window close, quit menu, restart). Idempotent, so a normal
          // quit that already shut down does no work twice.
          graceful_shutdown(app, "exit-requested");
        }
        _ => {}
      }
    });
}

#[cfg(test)]
mod tests {
  use super::*;

  // Ownership is now a process relationship (Job Object + child handle), not a
  // file, so the old marker/PID-verification tests are gone. The OS-level
  // guarantees are proven by the real-folder smoke tests in scripts/ci.

  #[test]
  fn health_probe_bounds_connect_short_but_allows_a_slow_reply() {
    // The fast connect timeout must be much shorter than the reply timeout: a
    // dead port fails fast, but a running server that is slow to answer still
    // gets the full IO_TIMEOUT to reply. This is the guard against the 150ms
    // probe wrongly declaring a slow-but-live server absent.
    assert!(sidecar::HEALTH_CONNECT_TIMEOUT < sidecar::IO_TIMEOUT_FOR_TEST);
  }
}
