use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationDecision {
  Allow,
  RedirectToShell,
  Deny,
}

/// Pure navigation policy for the desktop main window.
pub(crate) fn evaluate_navigation(
  url: &Url,
  expected_port: u16,
  stopped_or_recovering: bool,
) -> NavigationDecision {
  if url.scheme() != "http" {
    return NavigationDecision::Deny;
  }
  match url.host_str() {
    Some("tauri.localhost") => NavigationDecision::Allow,
    Some("127.0.0.1") if url.port() == Some(expected_port) => {
      if stopped_or_recovering {
        NavigationDecision::RedirectToShell
      } else {
        NavigationDecision::Allow
      }
    }
    _ => NavigationDecision::Deny,
  }
}

/// Resets the single-flight redirect flag on every completion/error path.
pub(crate) struct RedirectGuard(pub(crate) Arc<AtomicBool>);

impl Drop for RedirectGuard {
  fn drop(&mut self) {
    self.0.store(false, Ordering::Release);
  }
}

/// Navigates `window` to `url` with bounded async retries (covers transient
/// WebView2 navigation errors immediately after a listener swap). Aborts
/// immediately if `shutdown_intent` becomes requested between attempts.
pub(crate) async fn navigate_with_retry(
  window: &tauri::WebviewWindow,
  url: &Url,
  attempts: usize,
  shutdown_intent: &crate::core::shutdown_intent::ShutdownIntent,
) -> Result<(), String> {
  let max_attempts = attempts.max(1);
  let mut last_error = String::new();
  for attempt in 1..=max_attempts {
    if shutdown_intent.is_requested() {
      return Err("The RTWiki backend has stopped; reopen RTWiki.".to_string());
    }
    match window.navigate(url.clone()) {
      Ok(()) => return Ok(()),
      Err(err) => {
        last_error = err.to_string();
        log::warn!(
          "Window navigation to {url} failed on attempt {attempt}/{max_attempts}: {last_error}"
        );
        if attempt < max_attempts {
          tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
      }
    }
  }
  Err(last_error)
}

/// Surfaces a main-thread native dialog when the backend has already moved to
/// a new port but the desktop window could not reload it. Offers two honest
/// actions: open the live URL in the default browser or quit RTWiki cleanly.
pub(crate) fn show_navigation_failed_dialog(app: &tauri::AppHandle, port: u16, err: &str) {
  use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
  };

  const OPEN_BROWSER_LABEL: &str = "Open in browser";
  const QUIT_LABEL: &str = "Quit RTWiki";

  let url = crate::shell::browser_mode::loopback_url(port);
  let message = format!(
    "RTWiki is now running on {url}, but the desktop window could not reload ({err}).\n\nOpen RTWiki in your browser or quit RTWiki cleanly."
  );
  let dialog_app = app.clone();
  let dispatch = app.run_on_main_thread(move || {
    let answer_app = dialog_app.clone();
    dialog_app
      .dialog()
      .message(message)
      .title("RTWiki could not reload")
      .kind(MessageDialogKind::Warning)
      .buttons(MessageDialogButtons::OkCancelCustom(
        OPEN_BROWSER_LABEL.to_string(),
        QUIT_LABEL.to_string(),
      ))
      .show_with_result(move |result| match result {
        MessageDialogResult::Custom(label) if label == OPEN_BROWSER_LABEL => {
          crate::shell::browser_mode::open_in_browser(port);
        }
        MessageDialogResult::Ok => {
          crate::shell::browser_mode::open_in_browser(port);
        }
        _ => {
          super::lifecycle::quit_app(&answer_app);
        }
      });
  });
  if let Err(dispatch_err) = dispatch {
    log::warn!("Failed to dispatch navigation-failure dialog to main thread: {dispatch_err}");
  }
}

#[cfg(test)]
mod tests;
