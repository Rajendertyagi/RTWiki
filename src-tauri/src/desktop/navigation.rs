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

#[cfg(test)]
mod tests;
