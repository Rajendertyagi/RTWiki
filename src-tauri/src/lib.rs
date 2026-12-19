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
mod job;
mod sidecar;

use desktop::*;

use crate::core::config::{resolve_runtime_paths, RuntimePaths};
use crate::shell::backend::BackendMode;
use crate::shell::startup;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent};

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

/// Claims the close prompt: a second press while a dialog is up is a
/// duplicate; an unanswered prompt past the grace is lost.
fn claim_close_prompt(open: &Mutex<Option<Instant>>) -> ClosePromptClaim {
  match open.lock() {
    Ok(mut guard) => {
      if guard
        .map(|at| at.elapsed() < CLOSE_PROMPT_GRACE)
        .unwrap_or(false)
      {
        ClosePromptClaim::Duplicate
      } else {
        *guard = Some(Instant::now());
        ClosePromptClaim::Granted
      }
    }
    Err(_) => ClosePromptClaim::Unavailable,
  }
}

/// Releases an unanswered prompt so the next close press is not treated as a
/// duplicate for the rest of the grace period (used when the retry handshake
/// times out and the window is hidden to the tray).
fn release_close_prompt(open: &Mutex<Option<Instant>>) {
  if let Ok(mut guard) = open.lock() {
    *guard = None;
  }
}

/// Whether the webview may navigate to `url`.
///
/// Only RTWiki's own content is allowed: the bundled placeholder origin
/// (`http://tauri.localhost`) and the loopback server on the port the shell is
/// currently listening on. The port is an argument rather than a constant
/// because `restart_server` updates `ShellState.port` before navigating the
/// window to the new origin. Every other host, port and scheme (https, file,
/// javascript, ...) is refused so web content cannot steer the window.
fn is_allowed_navigation(url: &tauri::Url, expected_port: u16) -> bool {
  if url.scheme() != "http" {
    return false;
  }
  match url.host_str() {
    Some("tauri.localhost") => true,
    Some("127.0.0.1") => url.port() == Some(expected_port),
    _ => false,
  }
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
          shell::browser_mode::SecondLaunchAction::FocusWindow => show_main(app),
          shell::browser_mode::SecondLaunchAction::OpenBrowser => {
            sidecar::open_in_browser(shell_port(app));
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
      // Publish the handle for the panic hook's best-effort error dialog.
      set_panic_hook_app(app.handle().clone());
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
        close_prompt_signal: ClosePromptSignal::new(),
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
        // The allowed port is read live from shell state on every navigation:
        // restart_server updates it before navigating to a rebound listener.
        let nav_app = app.handle().clone();
        let builder = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
          .title("RTWiki")
          .inner_size(1280.0, 860.0)
          .min_inner_size(800.0, 600.0)
          .visible(false)
          // The webview may only show RTWiki's own origin; any other
          // navigation is cancelled so web content cannot steer the window.
          .on_navigation(move |url| is_allowed_navigation(url, shell_port(&nav_app)));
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
                  state
                    .close_behavior
                    .lock()
                    .ok()
                    .map(|g| *g)
                    .unwrap_or(sidecar::CloseBehavior::Ask),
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
                    .map(|s| s.close_prompt_signal.is_ready())
                    .unwrap_or(false);
                  // Claim the prompt: a second press while a dialog is up is a
                  // duplicate; an unanswered prompt past the grace is lost.
                  let claim = match state.as_ref() {
                    Some(s) => claim_close_prompt(&s.close_prompt_open),
                    None => ClosePromptClaim::Unavailable,
                  };
                  match claim {
                    ClosePromptClaim::Duplicate => {} // a dialog is already open
                    ClosePromptClaim::Granted
                      if ready && app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() =>
                    {
                      // The in-app dialog owns this press and will resolve it.
                    }
                    ClosePromptClaim::Granted => {
                      // The readiness handshake has not completed yet (the
                      // dialog mounts after the page loads). Wait on the
                      // dialog's readiness signal instead of polling, so a
                      // click during boot still shows the dialog.
                      let retry_app = app.clone();
                      let retry_win = win.clone();
                      let retry_dir = exe_dir.clone();
                      std::thread::spawn(move || {
                        let ready = retry_app
                          .try_state::<ShellState>()
                          .map(|s| {
                            s.close_prompt_signal
                              .wait_timeout(CLOSE_PROMPT_READY_TIMEOUT)
                          })
                          .unwrap_or(false);
                        if ready && retry_app.emit(CLOSE_REQUEST_EVENT, ()).is_ok() {
                          log::info!("Close dialog handshake completed on retry");
                          return;
                        }
                        // Still no listener: log the failure and apply the safe
                        // default rather than failing silently.
                        log::warn!("Close dialog handshake failed; hiding to tray");
                        // Release the claim: otherwise the next close click
                        // would be treated as a duplicate for the rest of the
                        // grace period.
                        if let Some(state) = retry_app.try_state::<ShellState>() {
                          release_close_prompt(&state.close_prompt_open);
                        }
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
      if let RunEvent::ExitRequested { api, .. } = event {
        // Covers system shutdown and any exit path that did not go through
        // quit_app (window close, quit menu, restart). Idempotent, so a
        // normal quit that already shut down does no work twice.
        on_exit_requested(app, &api);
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

  #[test]
  fn health_probe_bounds_connect_short_but_allows_a_slow_reply() {
    // The fast connect timeout must be much shorter than the reply timeout: a
    // dead port fails fast, but a running server that is slow to answer still
    // gets the full IO_TIMEOUT to reply. This is the guard against the 150ms
    // probe wrongly declaring a slow-but-live server absent.
    assert!(sidecar::HEALTH_CONNECT_TIMEOUT < sidecar::IO_TIMEOUT_FOR_TEST);
  }

  /// The retry handshake times out well before the claim grace expires, so a
  /// still-open claim would swallow the user's next close click.
  #[test]
  fn a_timed_out_close_prompt_can_be_reopened_immediately() {
    let open = Mutex::new(None);
    assert!(matches!(
      claim_close_prompt(&open),
      ClosePromptClaim::Granted
    ));
    assert!(matches!(
      claim_close_prompt(&open),
      ClosePromptClaim::Duplicate
    ));
    // What the retry timeout does before hiding to the tray.
    release_close_prompt(&open);
    assert!(
      matches!(claim_close_prompt(&open), ClosePromptClaim::Granted),
      "the next close click must not be ignored for the grace period"
    );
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
