//! RTWiki desktop shell (ADR-011).
//!
//! A thin Tauri 2 + WebView2 host for the existing web UI. The shell owns only
//! native concerns — window, tray icon, autostart registration, portable
//! window geometry, close behaviour and the backend's process model. All
//! application logic stays in the backend; the webview loads the same loopback
//! URL a browser would.
//!
//! Process model after the Phase 9 cutover:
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
//! Custom window chrome: on Windows the native title bar is removed
//! (`decorations(false)`); the frontend renders its own title bar + tab strip
//! via `<WindowChrome>` in `src/web/components/window-chrome.tsx`. Close
//! behaviour is held in a small in-memory cache that the backend refreshes
//! through the DB worker and updates after a successful settings write, so
//! Settings changes apply without restart and the close handler never opens
//! the database.
//!
//! The Rust-side `handle_window_close_requested` handler acts as a safety net: it fires
//! whenever `win.close()` is called (including from the JS chrome), so the
//! behaviour is always honoured even if the JS component fails to load.
/// Phase 2 backend foundation (plan §2.2 `core/`): config/paths, logger,
/// typed errors and the single-writer SQLite worker with the exact
/// 001–017 migration port. Public so `src-tauri/tests/` can exercise it
/// in-process.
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
/// plumbing. No listener is bound here; the shell binds and serves it
/// (`shell/backend.rs`).
pub mod http;
/// Phase 8 Round B headless lifecycle (plan §2.2 `shell/`): clean-exit and
/// startup markers, running-copy detection, the startup maintenance order
/// and the bounded idempotent shutdown sequence. No Tauri dependency; the
/// desktop shell wiring is Phase 9.
pub mod shell;

mod desktop;
mod geom;

use desktop::*;

use crate::core::config::{resolve_runtime_paths, RuntimePaths, DEFAULT_PORT};
use crate::core::shutdown_intent::ShutdownIntent;
use crate::shell::lifecycle::StartupRecoveryGate;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent};

/// Tokio worker threads for the shell runtime.
pub(crate) const SHELL_RUNTIME_WORKERS: usize = 4;
/// Upper bound on the shell runtime's blocking pool. It serves the bounded
/// DB-close joins and the restore's blocking validation/copy, never a pool of
/// long-lived threads.
pub(crate) const SHELL_RUNTIME_MAX_BLOCKING_THREADS: usize = 64;

/// Installs the shell's Tokio runtime as Tauri's async runtime.
///
/// The runtime is intentionally kept for the whole process: Tauri holds only
/// its `Handle`, so dropping it would shut the runtime down under every task.
/// Tauri panics when its async runtime is set a second time, so the setter
/// runs inside the once-initialised block: a second call is a no-op.
fn install_shell_runtime() {
  static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
  let _ = RUNTIME.get_or_init(|| {
    let runtime = tokio::runtime::Builder::new_multi_thread()
      .worker_threads(SHELL_RUNTIME_WORKERS)
      .max_blocking_threads(SHELL_RUNTIME_MAX_BLOCKING_THREADS)
      .thread_name("rtwiki-async")
      .enable_all()
      .build()
      .expect("RTWiki failed to build its Tokio runtime");
    tauri::async_runtime::set(runtime.handle().clone());
    runtime
  });
}

/// Whether the webview may navigate to `url`.
///
/// Only RTWiki's own content is allowed: the bundled placeholder origin
/// (`http://tauri.localhost`) and the loopback server on the port the shell is
/// currently listening on. The port is an argument rather than a constant
/// because `restart_server` updates `ShellState.port` before navigating the
/// window to the new origin. Every other host, port and scheme (https, file,
/// javascript, ...) is refused so web content cannot steer the window.
#[allow(dead_code)]
fn is_allowed_navigation(url: &tauri::Url, expected_port: u16) -> bool {
  crate::desktop::navigation::evaluate_navigation(url, expected_port, false)
    == crate::desktop::navigation::NavigationDecision::Allow
}

pub fn run() {
  // The one process-wide async runtime, installed before Tauri's first async
  // use. Tauri's default is one worker per logical CPU and up to 512 blocking
  // threads; the shell's async work is a handful of tasks (the Axum listener,
  // two backup timers, the shutdown watcher, bounded DB-close joins), so a
  // small fixed pool bounds the footprint without starving it.
  install_shell_runtime();

  // CLI flags (tolerant scan in `shell::cli`): unknown arguments are skipped
  // without discarding a recognised flag, so the shell keeps launching exactly
  // as before. The single-instance callback reads the *second* process's raw
  // argv, so it keeps its own `--no-open` check.
  let cli = shell::cli::Cli::try_parse_or_default();
  let browser_arg = cli.browser;
  let no_open_arg = cli.no_open;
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
  // Record any later panic (payload, location, backtrace) in that same log;
  // the dialog half activates once Tauri publishes its AppHandle in setup.
  install_panic_hook();
  log::info!("RTWiki shell starting");

  let setup_paths = runtime_paths.clone();

  tauri::Builder::default()
    .plugin(tauri_plugin_single_instance::init(
      |app: &AppHandle, args: Vec<String>, _cwd: String| {
        // Second launch: the plugin keeps one process, so this runs in the
        // first instance. With no main window (browser mode) there is
        // nothing to focus, so open the running backend in the browser
        // instead of a no-op.
        let no_open = args.iter().any(|a| a == "--no-open");
        match shell::browser_mode::second_launch_action(main_window(app).is_some(), no_open) {
          shell::browser_mode::SecondLaunchAction::FocusWindow => {
            if let Err(err) =
              crate::desktop::close_request::CloseRequestManager::request_show_main(app)
            {
              log::warn!("Second-launch focus window failed: {err}");
            }
          }
          shell::browser_mode::SecondLaunchAction::OpenBrowser => {
            shell::browser_mode::open_in_browser(shell_port(app));
          }
          shell::browser_mode::SecondLaunchAction::Nothing => {
            log::info!("Second launch with --no-open: not opening the browser");
          }
        }
      },
    ))
    .plugin(tauri_plugin_autostart::init(
      tauri_plugin_autostart::MacosLauncher::LaunchAgent,
      None,
    ))
    .plugin(tauri_plugin_notification::init())
    .plugin(tauri_plugin_dialog::init())
    .on_menu_event(on_menu)
    // Register authoritative close-request, lifecycle, and restore commands.
    .invoke_handler(tauri::generate_handler![
      crate::desktop::close_request::get_close_request_state,
      crate::desktop::close_request::begin_close_request,
      crate::desktop::close_request::resolve_close_request,
      app_ready,
      crate::desktop::restore_ipc::restart_server,
      crate::desktop::restore_ipc::quit_application,
      crate::desktop::restore_ipc::get_startup_recovery_status,
      crate::desktop::restore_ipc::get_restore_status,
      crate::desktop::backend_lifecycle::shell::get_backend_lifecycle,
    ])
    .setup(move |app| {
      let paths = setup_paths.clone();
      let browser_mode = browser_arg;
      let no_open = no_open_arg;
      // Publish the handle for the panic hook's best-effort error dialog.
      set_panic_hook_app(app.handle().clone());
      // Do not touch SQLite synchronously inside Tauri `.setup()` (`F02`):
      // `start_server` resolves any persisted port from the database on its
      // background thread after restore recovery settles and publishes it to
      // `ShellState.port`.
      let initial_port = port_override.unwrap_or(DEFAULT_PORT);
      app.manage(ShellState {
        paths: paths.clone(),
        backend: Arc::new(BackendSlot::new()),
        port: Mutex::new(initial_port),
        port_override,
        shutdown_intent: Arc::new(ShutdownIntent::new()),
        geometry: Arc::new(geom::GeometrySaver::new()),
        close_request: Arc::new(crate::desktop::close_request::CloseRequestManager::new()),
        window_revealed: AtomicBool::new(false),
        close_behavior: Arc::new(Mutex::new(CloseBehavior::Ask)),
        startup_recovery: Arc::new(StartupRecoveryGate::new()),
        startup_recovery_payload: Arc::new(Mutex::new(None)),
        last_terminal_restore: Mutex::new(None),
        redirect_in_flight: Arc::new(AtomicBool::new(false)),
        lifecycle: Arc::new(crate::desktop::backend_lifecycle::BackendLifecycle::new()),
      });
      spawn_desktop_exit_executor(app.handle().clone());
      log::info!("Shell initial port: {initial_port}");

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
              if let Err(err) =
                crate::desktop::close_request::CloseRequestManager::request_show_main(
                  tray.app_handle(),
                )
              {
                log::warn!("Tray icon click reveal failed: {err}");
              }
            }
          }
        });
      if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
      }
      tray.build(app)?;

      // Start the backend NOW, in parallel with the slow WebView2 window
      // creation below, so the window engine and the backend boot overlap.
      let server_app = app.handle().clone();
      std::thread::spawn(move || start_server(server_app));

      if !browser_mode {
        // Created hidden on the bundled placeholder page. The loopback URL is
        // navigated to only after /health answers, so WebView2 never renders a
        // connection-error page during the backend's boot gap.
        // The allowed port is read live from shell state on every navigation:
        // restart_server updates it before navigating to a rebound listener.
        let nav_app = app.handle().clone();
        let builder = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
          .title("RTWiki")
          .inner_size(1280.0, 860.0)
          .min_inner_size(800.0, 600.0)
          .visible(false)
          // The webview may only show RTWiki's own origin; when the owned
          // loopback backend is stopped/recovering, redirect to the bundled
          // recovery placeholder via a single-flight main-thread navigation.
          .on_navigation(move |url| {
            let stopped_or_recovering = nav_app
              .try_state::<ShellState>()
              .is_some_and(|state| state.is_loopback_stopped_or_recovering());
            match crate::desktop::navigation::evaluate_navigation(
              url,
              shell_port(&nav_app),
              stopped_or_recovering,
            ) {
              crate::desktop::navigation::NavigationDecision::Allow => true,
              crate::desktop::navigation::NavigationDecision::Deny => false,
              crate::desktop::navigation::NavigationDecision::RedirectToShell => {
                if let Some(state) = nav_app.try_state::<ShellState>() {
                  if state
                    .redirect_in_flight
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                  {
                    let guard =
                      crate::desktop::navigation::RedirectGuard(state.redirect_in_flight.clone());
                    let app_for_nav = nav_app.clone();
                    let nav_result = nav_app.run_on_main_thread(move || {
                      let _guard = guard;
                      let Some(window) = app_for_nav.get_webview_window("main") else {
                        log::warn!("Recovery redirect skipped: main window not found");
                        return;
                      };
                      match "http://tauri.localhost/index.html".parse() {
                        Ok(url) => {
                          if let Err(err) = window.navigate(url) {
                            log::warn!("Recovery redirect navigation failed: {err}");
                          }
                        }
                        Err(err) => {
                          log::warn!("Recovery redirect URL parse failed: {err}");
                        }
                      }
                    });
                    if let Err(err) = nav_result {
                      log::warn!("Recovery redirect dispatch failed: {err}");
                    }
                  }
                }
                false
              }
            }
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
        window.on_window_event(move |event| match event {
          tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            maybe_save_geometry(win.app_handle());
          }
          tauri::WindowEvent::CloseRequested { api, .. } => {
            handle_window_close_requested(win.app_handle(), &win, api);
          }
          _ => {}
        });
      }

      let handle = app.handle().clone();
      std::thread::spawn(move || navigate_and_reveal(handle, browser_mode, no_open));
      Ok(())
    })
    .build(tauri::generate_context!())
    .expect("RTWiki failed to build")
    .run(|app, event| {
      if let RunEvent::ExitRequested { code, api, .. } = event {
        // Covers system shutdown, programmatic exit, restart, and any exit
        // path routed through Tauri's 8-row `should_prevent_exit` truth table.
        on_exit_requested(app, code, &api);
      }
    });
}
#[cfg(test)]
mod tests {
  use super::*;

  // The backend is in-process, so there is no owned child process to track;
  // the OS-level guarantees that remain (parser worker Job Object) are in
  // documents::worker and the real-folder smoke tests in scripts/ci.

  #[test]
  fn installing_the_shell_runtime_twice_is_a_no_op() {
    // Tauri panics when its async runtime is set a second time; the
    // once-initialised block must make the second call return the existing
    // runtime instead of calling the setter again.
    install_shell_runtime();
    install_shell_runtime();
  }

  #[test]
  fn the_shell_runtime_is_small_but_not_starved() {
    // A handful of async tasks: the listener, two backup timers, the shutdown
    // watcher and Tauri's own. Enough workers to keep them responsive, far
    // below one per logical CPU on a big machine.
    assert!((1..=8).contains(&SHELL_RUNTIME_WORKERS));
    // The blocking pool serves bounded DB-close joins and the restore's
    // blocking validation/copy: never Tauri's unbounded default of 512.
    const { assert!(SHELL_RUNTIME_MAX_BLOCKING_THREADS >= 8) };
    const { assert!(SHELL_RUNTIME_MAX_BLOCKING_THREADS < 512) };
  }

  fn navigation_allowed(raw: &str, expected_port: u16) -> bool {
    is_allowed_navigation(
      &tauri::Url::parse(raw).expect("valid test url"),
      expected_port,
    )
  }

  /// The webview may show the bundled placeholder origin and the loopback
  /// server on exactly the live port; every other host, port and scheme is
  /// refused.
  #[test]
  fn navigation_is_limited_to_the_bundled_origin_and_the_live_loopback_port() {
    const PORT: u16 = 8123;
    for allowed in [
      "http://tauri.localhost",
      "http://tauri.localhost/",
      "http://tauri.localhost/index.html",
      "http://127.0.0.1:8123",
      "http://127.0.0.1:8123/",
      "http://127.0.0.1:8123/api/pages?q=1",
    ] {
      assert!(
        navigation_allowed(allowed, PORT),
        "{allowed} must be allowed"
      );
    }
    for refused in [
      // Mismatched loopback port: the shell rebound to a new listener.
      "http://127.0.0.1:8124/",
      // Loopback without the explicit live port.
      "http://127.0.0.1/",
      // Another host, even on the right port.
      "http://localhost:8123/",
      "http://example.com:8123/",
      // Non-http schemes, including a script URL and a local file.
      "https://127.0.0.1:8123/",
      "https://tauri.localhost/",
      "file:///C:/Windows/System32/calc.exe",
      "javascript:alert(1)",
    ] {
      assert!(
        !navigation_allowed(refused, PORT),
        "{refused} must be refused"
      );
    }
  }
}
