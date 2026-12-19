//! Browser-mode launch decisions (Phase 9) — the `--browser` half of the
//! shell, kept pure so it is testable without opening anything.
//!
//! Bun's server opens the browser by default and takes `--no-open` to
//! suppress it (`src/server/index.ts` `parseArgs`, `bootstrap.ts:644-654`).
//! The desktop shell has always started its server with `--no-open` and
//! opened the browser itself only in `--browser` mode
//! (`navigate_and_reveal` in `src-tauri/src/lib.rs`). After the in-process
//! cutover the browser is opened by the shell directly, so the same two
//! switches apply: `--browser` asks for it, `--no-open` suppresses it.
//!
//! No OS call beyond opening the browser lives here: [`open_in_browser`] is
//! the one launch action, and it opens only the loopback origin.

use crate::core::config::DEFAULT_HOST;

/// The URL browser mode opens: the same loopback origin the window would
/// load, so both modes talk to the one in-process backend.
pub fn browser_url(host: &str, port: u16) -> String {
  format!("http://{host}:{port}/")
}

/// Convenience for the production host (`127.0.0.1`).
pub fn loopback_url(port: u16) -> String {
  browser_url(DEFAULT_HOST, port)
}

/// Opens the running backend in the system browser (browser mode, the tray's
/// "Open in Browser" and a second launch without a window). The URL is always
/// the loopback origin - nothing user-supplied reaches the opener.
pub fn open_in_browser(port: u16) {
  let _ = opener::open_browser(loopback_url(port));
}

/// Whether this launch should open the system browser: only in browser mode,
/// and only when `--no-open` was not given.
pub fn should_open_browser(browser_mode: bool, no_open: bool) -> bool {
  browser_mode && !no_open
}

/// What a second launch does in the already-running instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondLaunchAction {
  /// A main window exists: bring it forward.
  FocusWindow,
  /// No main window (browser mode): open the system browser at the running
  /// backend's port, so the user sees something instead of a no-op.
  OpenBrowser,
  /// No main window and `--no-open`: deliberately open nothing.
  Nothing,
}

/// The second-launch decision. A main window always wins: it is focused
/// whatever the flags say. Without one, the running backend is opened in the
/// browser, unless `--no-open` asks for nothing.
pub fn second_launch_action(has_main_window: bool, no_open: bool) -> SecondLaunchAction {
  if has_main_window {
    SecondLaunchAction::FocusWindow
  } else if no_open {
    SecondLaunchAction::Nothing
  } else {
    SecondLaunchAction::OpenBrowser
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn browser_url_is_the_same_loopback_origin_the_window_uses() {
    assert_eq!(loopback_url(8080), "http://127.0.0.1:8080/");
    assert_eq!(browser_url("127.0.0.1", 9123), "http://127.0.0.1:9123/");
    assert_eq!(browser_url("localhost", 80), "http://localhost:80/");
  }

  #[test]
  fn only_browser_mode_opens_a_browser_and_no_open_suppresses_it() {
    assert!(should_open_browser(true, false));
    assert!(!should_open_browser(true, true));
    // Desktop mode never opens the browser, whatever --no-open says.
    assert!(!should_open_browser(false, false));
    assert!(!should_open_browser(false, true));
  }

  #[test]
  fn a_second_launch_focuses_the_window_or_opens_the_browser_when_there_is_none() {
    // Windowed instance: focus wins, whatever the flags say.
    assert_eq!(
      second_launch_action(true, false),
      SecondLaunchAction::FocusWindow
    );
    assert_eq!(
      second_launch_action(true, true),
      SecondLaunchAction::FocusWindow
    );
    // Browser mode has no window: open the browser at the running backend,
    // and honour --no-open.
    assert_eq!(
      second_launch_action(false, false),
      SecondLaunchAction::OpenBrowser
    );
    assert_eq!(
      second_launch_action(false, true),
      SecondLaunchAction::Nothing
    );
  }
}
