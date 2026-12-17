//! Host allowlist (Phase 4 task 2) — port of
//! `src/server/utils/request-host.ts`, applied on EVERY request.
//!
//! Binding to `127.0.0.1` stops a *remote* host; it does nothing about a
//! page already open in the user's browser. A DNS-rebinding attack
//! points an attacker hostname at `127.0.0.1`; the browser believes it
//! is same-origin, sends no `Origin`/`Sec-Fetch-Site`, and
//! `isSameOrigin` accepts for CLI clients — so `Host` is the one header
//! that reliably differs. The check is deliberately permissive
//! (hostname only, port ignored, `127.0.0.0/8` whole, configured host
//! admitted, missing/unparseable `Host` allowed): blocking a legitimate
//! user is worse than the bug prevented. See the Bun module header for
//! the full rationale; the semantics below are copied exactly.

use crate::core::error::forbidden_response;
use crate::core::state::AppState;
use axum::{
  body::Body,
  extract::{Request, State},
  http::Request as HttpRequest,
  middleware::Next,
  response::Response,
};
use std::sync::Arc;

/// Hostnames matched by name (`LOOPBACK_HOSTNAMES`, `request-host.ts:50`).
/// `127.0.0.0/8` is matched by rule, not here.
const LOOPBACK_HOSTNAMES: [&str; 3] = ["localhost", "::1", "0:0:0:0:0:0:0:1"];

/// True when a hostname is loopback: a named loopback host, or any
/// address matching `^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$` (no octet range
/// validation, exactly as Bun). Brackets around an IPv6 literal are
/// stripped. Port of `isLoopbackHostname` (`request-host.ts:58-65`).
pub fn is_loopback_hostname(hostname: &str) -> bool {
  let candidate = hostname.trim().to_lowercase();
  let candidate = candidate
    .strip_prefix('[')
    .and_then(|rest| rest.strip_suffix(']'))
    .unwrap_or(&candidate);
  if LOOPBACK_HOSTNAMES.contains(&candidate) {
    return true;
  }
  is_loopback_ipv4(candidate)
}

/// `^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$` without a regex engine.
fn is_loopback_ipv4(candidate: &str) -> bool {
  let Some(rest) = candidate.strip_prefix("127.") else {
    return false;
  };
  let parts: Vec<&str> = rest.split('.').collect();
  parts.len() == 3
    && parts
      .iter()
      .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The hostname part of a `Host` header, with port and IPv6 brackets
/// handled exactly as Bun (`extractHostname`, `request-host.ts:122-147`).
/// Returns `None` when it cannot be read (empty, or `[` with no `]`).
pub fn extract_hostname(host_header: &str) -> Option<String> {
  let value = host_header.trim();
  if value.is_empty() {
    return None;
  }
  // IPv6 literal: [::1]:8080 -> [::1]
  if let Some(rest) = value.strip_prefix('[') {
    let close = rest.find(']')?;
    return Some(value[..close + 2].to_string());
  }
  // A BARE IPv6 literal (::1): two or more colons and no bracket means
  // there is no port to strip — the text after the last colon is part
  // of the address, not a port.
  if value.matches(':').count() >= 2 {
    return Some(value.to_string());
  }
  // Strip the port only when the trailing segment is numeric.
  match value.rfind(':') {
    None => Some(value.to_string()),
    Some(last_colon) => {
      let port = &value[last_colon + 1..];
      if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
        Some(value[..last_colon].to_string())
      } else {
        Some(value.to_string())
      }
    }
  }
}

/// True when the `Host` header's hostname is loopback, the configured
/// host, or something not recognised well enough to judge. Port of
/// `isAllowedHost` (`request-host.ts:82-111`).
pub fn is_allowed_host(host_header: Option<&str>, configured_host: &str) -> bool {
  is_allowed_host_prepared(host_header, &configured_host.to_lowercase())
}

/// [`is_allowed_host`] with the configured host already lowercased
/// (precomputed once in `AppState`), so the request path allocates only
/// for the header's own hostname.
pub(crate) fn is_allowed_host_prepared(
  host_header: Option<&str>,
  configured_host_lowercase: &str,
) -> bool {
  // Fail open: a browser always sends a well-formed Host, so an absent
  // or unparseable value is an unfamiliar client, not rebinding.
  let Some(host_header) = host_header else {
    return true;
  };
  let Some(hostname) = extract_hostname(host_header) else {
    return true;
  };
  let candidate = hostname.to_lowercase();
  if is_loopback_hostname(&candidate) {
    return true;
  }
  if candidate == configured_host_lowercase {
    return true;
  }
  // Any bracketed value is admitted (see the Bun comment at
  // request-host.ts:95-108): brackets are not legal in a DNS name, so a
  // rebinding attack cannot produce this form.
  if candidate.starts_with('[') && candidate.ends_with(']') {
    return true;
  }
  false
}

/// State-changing methods (`UNSAFE_METHODS`, `request-host.ts:73`).
/// `GET`/`HEAD`/`OPTIONS` stay reachable for the health check and shell.
pub fn is_unsafe_method(method: &str) -> bool {
  matches!(
    method.to_ascii_uppercase().as_str(),
    "POST" | "PUT" | "PATCH" | "DELETE"
  )
}

/// The Host guard middleware (`app.ts:228-237`, host half). Runs on
/// every request; rejection is `403 {"error":"Forbidden","code":"forbidden"}`.
pub async fn host_guard(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
  next: Next,
) -> Response {
  let host_header = req
    .headers()
    .get(axum::http::header::HOST)
    .and_then(|v| v.to_str().ok())
    .map(str::to_string);
  if !is_allowed_host_prepared(host_header.as_deref(), state.configured_host_lowercase()) {
    let method = req.method().to_string();
    let host_for_log = host_header.clone();
    state.logger.warn(
      "Rejected request with an unrecognised Host header",
      &[
        ("event", serde_json::json!("request_host_rejected")),
        ("method", serde_json::json!(method)),
        ("host", serde_json::json!(host_for_log)),
      ],
    );
    return forbidden_response();
  }
  next.run(req).await
}

/// Convenience for tests/callers holding a bare `http::Request`.
pub fn request_host_allowed(req: &HttpRequest<Body>, configured_host: &str) -> bool {
  let host_header = req
    .headers()
    .get(axum::http::header::HOST)
    .and_then(|v| v.to_str().ok());
  is_allowed_host(host_header, configured_host)
}

#[cfg(test)]
mod tests {
  use super::*;

  const CONFIGURED: &str = "127.0.0.1";

  #[test]
  fn loopback_hosts_allowed() {
    for host in [
      "127.0.0.1",
      "127.0.0.1:8080",
      "localhost",
      "localhost:8080",
      "LOCALHOST:8080",
      "[::1]",
      "[::1]:8080",
      "127.0.0.2",
      "127.1.2.3:9999",
      "  127.0.0.1:8080  ",
    ] {
      assert!(
        is_allowed_host(Some(host), CONFIGURED),
        "{host} must be allowed"
      );
    }
  }

  #[test]
  fn foreign_hosts_refused() {
    for host in [
      "attacker.example",
      "attacker.example:8080",
      "evil.test",
      "localhost.attacker.example",
      "localhost.evil.example:8080",
      "notlocalhost",
      "127.0.0.1.evil.example",
      "127.0.0.1evil.example",
    ] {
      assert!(
        !is_allowed_host(Some(host), CONFIGURED),
        "{host} must be refused"
      );
    }
  }

  #[test]
  fn configured_host_allowed_others_refused() {
    assert!(is_allowed_host(Some("192.168.1.50:8080"), "192.168.1.50"));
    assert!(is_allowed_host(Some("nas.local"), "nas.local"));
    assert!(!is_allowed_host(Some("attacker.example"), "192.168.1.50"));
  }

  #[test]
  fn prepared_host_check_matches_mixed_case() {
    // The middleware passes the AppState-precomputed lowercase host.
    assert!(is_allowed_host_prepared(
      Some("Nas.Local:8080"),
      "nas.local"
    ));
    assert!(is_allowed_host_prepared(Some("[::1]"), "nas.local"));
    assert!(is_allowed_host_prepared(None, "nas.local"));
    assert!(!is_allowed_host_prepared(
      Some("attacker.example"),
      "nas.local"
    ));
  }

  #[test]
  fn relaxed_by_design() {
    assert!(is_allowed_host(None, CONFIGURED));
    assert!(is_allowed_host(Some(""), CONFIGURED));
    assert!(is_allowed_host(Some("   "), CONFIGURED));
    assert!(is_allowed_host(Some("[::1"), CONFIGURED));
    assert!(is_allowed_host(Some("127.0.0.1:1"), CONFIGURED));
    assert!(is_allowed_host(Some("127.0.0.1:65535"), CONFIGURED));
  }

  #[test]
  fn ipv6_handling() {
    assert!(is_allowed_host(Some("[::1]"), CONFIGURED));
    assert!(is_allowed_host(Some("[::1]:8080"), CONFIGURED));
    assert!(is_allowed_host(Some("[0:0:0:0:0:0:0:1]"), CONFIGURED));
    assert!(is_allowed_host(Some("::1"), CONFIGURED));
    assert!(is_allowed_host(Some("0:0:0:0:0:0:0:1"), CONFIGURED));
    // Bare IPv6 with a trailing numeric segment is read whole: not
    // loopback by name, not bracketed, not the configured host.
    assert!(!is_allowed_host(Some("::1:8080"), CONFIGURED));
    for host in ["[1.2.3.4]", "[attacker.example]", "[anything]", "[::2]"] {
      assert!(
        is_allowed_host(Some(host), CONFIGURED),
        "{host} bracketed fallback"
      );
    }
    for host in [
      "attacker.example",
      "attacker.example:8080",
      "::2",
      "2001:db8::1",
    ] {
      assert!(
        !is_allowed_host(Some(host), CONFIGURED),
        "{host} must be refused"
      );
    }
  }

  #[test]
  fn unsafe_methods() {
    for method in ["POST", "PUT", "PATCH", "DELETE", "post"] {
      assert!(is_unsafe_method(method), "{method}");
    }
    for method in ["GET", "HEAD", "OPTIONS", "get"] {
      assert!(!is_unsafe_method(method), "{method}");
    }
  }
}
