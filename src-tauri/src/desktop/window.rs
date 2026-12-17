use super::lifecycle::quit_app;
use super::state::ShellState;
use crate::geom;
use crate::sidecar;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tauri::{AppHandle, Manager, WebviewWindow};

pub(crate) fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
  app.get_webview_window("main")
}
pub(crate) fn show_main(app: &AppHandle) {
  if let Some(window) = main_window(app) {
    let _ = window.show();
    let _ = window.set_focus();
  }
}

/// Reveals the main window exactly once, after the real app page has loaded.
/// The frontend's `app_ready` command calls this; the atomic guard makes
/// repeated calls no-ops.
pub(crate) fn reveal_main_window(app: &AppHandle) {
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
pub(crate) fn save_geometry(app: &AppHandle) {
  if let (Some(window), Some(state)) = (main_window(app), app.try_state::<ShellState>()) {
    geom::save_current(&state.paths.exe_dir, &window);
  }
}

/// Persist geometry on move/resize, throttled so a drag does not write the file
/// on every event. Close/quit remain the authoritative, unthrottled final write.
pub(crate) fn maybe_save_geometry(app: &AppHandle) {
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
/// Tauri invoke command: read current close behaviour from the settings table.
/// Called by the JS `<WindowChrome>` component on every close-button press so
/// the behaviour always reflects the latest Settings selection without restart.
#[tauri::command]
pub(crate) fn get_close_behavior(app: AppHandle) -> String {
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
    sidecar::CloseBehavior::Minimize => "minimize".to_string(),
    sidecar::CloseBehavior::Quit => "quit".to_string(),
    sidecar::CloseBehavior::Ask => "ask".to_string(),
  }
}
/// Called by the frontend once React has actually mounted and rendered. This
/// is the authoritative "the app is on screen" signal: WebView2 fires
/// `PageLoadEvent::Finished` even for an `ERR_CONNECTION_REFUSED` error page,
/// so revealing on that event showed a connection-error flash during boot. The
/// frontend only reaches this call when the real SPA rendered, so the window is
/// revealed only when there is something real to show.
#[tauri::command]
pub(crate) fn app_ready(app: AppHandle) {
  log::info!("app_ready invoked");
  reveal_main_window(&app);
}

/// Called by the in-app close dialog on mount. Proves a listener exists and
/// clears any prompt flag left behind by a webview reload, so a close press is
/// never emitted into the void. Mirrors Codeg's close-prompt handshake.
#[tauri::command]
pub(crate) fn close_dialog_ready(app: AppHandle) {
  log::info!("close_dialog_ready invoked");
  if let Some(state) = app.try_state::<ShellState>() {
    state.close_prompt_signal.set_ready();
    if let Ok(mut guard) = state.close_prompt_open.lock() {
      *guard = None;
    }
  }
}

/// Resolves an outstanding close prompt. Releases the prompt flag first so a
/// persistence failure can never wedge the close button, then carries out the
/// chosen action. `action` is "minimize", "quit" or "cancel".
#[tauri::command]
pub(crate) fn resolve_close_request(app: AppHandle, action: String) {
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
