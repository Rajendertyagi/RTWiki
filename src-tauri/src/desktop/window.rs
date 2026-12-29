use super::close_request::{CloseRequestManager, WindowOpOutcome};
use super::settings::CloseBehavior;
use super::state::ShellState;
use crate::features::settings::service as settings_service;
use crate::geom;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager, WebviewWindow};

pub(crate) fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
  app.get_webview_window("main")
}

pub(crate) fn show_main(app: &AppHandle) -> Result<(), String> {
  let window = main_window(app).ok_or_else(|| "main window is unavailable".to_string())?;
  window.show().map_err(|err| err.to_string())?;
  if let Err(err) = window.unminimize() {
    log::warn!("Best-effort window.unminimize() failed after show(): {err}");
  }
  if let Err(err) = window.set_focus() {
    log::warn!("Best-effort window.set_focus() failed after show(): {err}");
  }
  Ok(())
}

pub(crate) fn hide_main(app: &AppHandle) -> Result<(), String> {
  save_geometry(app);
  let window = main_window(app).ok_or_else(|| "main window is unavailable".to_string())?;
  window.hide().map_err(|err| err.to_string())
}

/// Reveals the main window once after the real app page has loaded.
/// Never latches `window_revealed` on `Queued`, `SkippedExitActive`, or `Err`.
pub(crate) fn reveal_main_window(app: &AppHandle) {
  let Some(state) = app.try_state::<ShellState>() else {
    return;
  };
  if state.window_revealed.load(Ordering::Acquire) {
    return;
  }
  match CloseRequestManager::request_show_main(app) {
    Ok(WindowOpOutcome::Completed) => {
      state.window_revealed.store(true, Ordering::Release);
    }
    Ok(WindowOpOutcome::Queued | WindowOpOutcome::SkippedExitActive) => {}
    Err(err) => {
      log::warn!(
        "reveal_main_window failed; leaving window_revealed=false for fallback retry: {err}"
      );
    }
  }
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

pub(crate) fn store_close_behavior(app: &AppHandle, behavior: CloseBehavior) {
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

/// Refreshes the close-behaviour cache through an explicit DB worker, for the
/// startup path that has the worker before the backend is published.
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
