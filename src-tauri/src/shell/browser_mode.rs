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
//! No OS call lives here: the caller performs the launch through the
//! existing loopback-only `sidecar::open_in_browser` helper.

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

/// Whether this launch should open the system browser: only in browser mode,
/// and only when `--no-open` was not given.
pub fn should_open_browser(browser_mode: bool, no_open: bool) -> bool {
  browser_mode && !no_open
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
}
