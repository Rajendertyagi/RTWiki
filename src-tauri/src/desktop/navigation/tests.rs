use super::{evaluate_navigation, NavigationDecision, RedirectGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::Url;

fn url(raw: &str) -> Url {
  Url::parse(raw).expect("valid test url")
}

#[test]
fn evaluate_navigation_rejects_external_origins() {
  for raw in [
    "https://tauri.localhost/",
    "http://localhost:8123/",
    "http://example.com/",
    "http://127.0.0.1/",
    "http://127.0.0.1:9999/",
    "file:///etc/passwd",
  ] {
    assert_eq!(
      evaluate_navigation(&url(raw), 8123, false),
      NavigationDecision::Deny,
      "{raw}"
    );
  }
}

#[test]
fn evaluate_navigation_allows_tauri_localhost_without_looping() {
  assert_eq!(
    evaluate_navigation(&url("http://tauri.localhost/index.html"), 8123, true),
    NavigationDecision::Allow
  );
}

#[test]
fn evaluate_navigation_allows_loopback_while_running() {
  assert_eq!(
    evaluate_navigation(&url("http://127.0.0.1:8123/#/settings"), 8123, false),
    NavigationDecision::Allow
  );
}

#[test]
fn evaluate_navigation_redirects_loopback_when_stopped_or_recovering() {
  assert_eq!(
    evaluate_navigation(&url("http://127.0.0.1:8123/api/pages"), 8123, true),
    NavigationDecision::RedirectToShell
  );
}

#[test]
fn redirect_guard_resets_flag_on_drop() {
  let flag = Arc::new(AtomicBool::new(true));
  {
    let _guard = RedirectGuard(flag.clone());
    assert!(flag.load(Ordering::Acquire));
  }
  assert!(!flag.load(Ordering::Acquire));
}
