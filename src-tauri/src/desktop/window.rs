use super::lifecycle::quit_app;
use super::settings::CloseBehavior;
use super::state::{backend_entry, BackendEntry, ShellState};
use crate::features::settings::service as settings_service;
use crate::geom;
use std::sync::atomic::Ordering;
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
/// Captures the current geometry and records it for the coalescing writer.
/// The write itself (throttle, worker) lives in [`geom::GeometrySaver`], so this
/// never touches the database on the caller's thread.
pub(crate) fn save_geometry(app: &AppHandle) {
  record_geometry(app);
}

/// Persist geometry on move/resize: the saver coalesces the events and keeps
/// the 500 ms throttle, so a drag does not queue a write per event.
pub(crate) fn maybe_save_geometry(app: &AppHandle) {
  record_geometry(app);
}

fn record_geometry(app: &AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  let Some(window) = main_window(app) else {
    return;
  };
  if let Some(geometry) = geom::capture(&window) {
    state.geometry.record(geometry);
  }
}

/// The close handler's synchronous source: the in-memory cache only, never a
/// database connection.
pub(crate) fn cached_close_behavior(app: &AppHandle) -> CloseBehavior {
  app
    .try_state::<ShellState>()
    .map(|state| {
      *state
        .close_behavior
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    })
    .unwrap_or(CloseBehavior::Ask)
}

fn store_close_behavior(app: &AppHandle, behavior: CloseBehavior) {
  if let Some(state) = app.try_state::<ShellState>() {
    *state
      .close_behavior
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner()) = behavior;
  }
}

/// The cache-fallback decision: only a value the stored text actually names
/// replaces the remembered one; a missing, corrupt or unknown value keeps it.
pub(crate) fn resolve_close_behavior(
  remembered: CloseBehavior,
  stored: Option<&str>,
) -> CloseBehavior {
  stored
    .and_then(CloseBehavior::from_stored)
    .unwrap_or(remembered)
}

/// Refreshes the close-behaviour cache through the backend's DB worker and
/// returns the value now cached. A missing backend (still starting, borrowed
/// or failed) or a failed read keeps the remembered value.
pub(crate) async fn refresh_close_behavior(app: &AppHandle) -> CloseBehavior {
  let Some(BackendEntry::Running(backend)) = backend_entry(app) else {
    return cached_close_behavior(app);
  };
  let worker = backend.database();
  refresh_close_behavior_from(app, &worker).await
}

/// [`refresh_close_behavior`] against an explicit worker, for the startup path
/// that has the worker before the backend is published.
pub(crate) async fn refresh_close_behavior_from(
  app: &AppHandle,
  worker: &crate::core::db::DbWorker,
) -> CloseBehavior {
  let remembered = cached_close_behavior(app);
  let refreshed = match settings_service::read_desktop_settings(worker).await {
    Ok(settings) => resolve_close_behavior(remembered, Some(&settings.close_behavior)),
    Err(_) => remembered,
  };
  store_close_behavior(app, refreshed);
  refreshed
}

/// Tauri invoke command: refresh and return the current close behaviour.
/// Called by the JS `<WindowChrome>` component on every close-button press so
/// the behaviour always reflects the latest Settings selection without
/// restart. The read goes through the DB worker; the close event itself only
/// reads the cache.
#[tauri::command]
pub(crate) async fn get_close_behavior(app: AppHandle) -> String {
  refresh_close_behavior(&app).await.as_str().to_string()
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

#[cfg(test)]
mod tests {
  use super::*;

  /// A stored value the shell cannot name keeps the remembered behaviour -
  /// never a silent reset to Ask.
  #[test]
  fn a_corrupt_stored_value_keeps_the_remembered_one() {
    assert_eq!(
      resolve_close_behavior(CloseBehavior::Minimize, Some("tray")),
      CloseBehavior::Minimize
    );
    assert_eq!(
      resolve_close_behavior(CloseBehavior::Quit, Some("")),
      CloseBehavior::Quit
    );
    assert_eq!(
      resolve_close_behavior(CloseBehavior::Minimize, None),
      CloseBehavior::Minimize
    );
  }

  #[test]
  fn a_known_stored_value_replaces_the_remembered_one() {
    assert_eq!(
      resolve_close_behavior(CloseBehavior::Ask, Some("quit")),
      CloseBehavior::Quit
    );
    assert_eq!(
      resolve_close_behavior(CloseBehavior::Quit, Some("minimize")),
      CloseBehavior::Minimize
    );
  }
}
