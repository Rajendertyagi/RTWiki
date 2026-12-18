//! Same-origin guard for unsafe methods (Phase 4 task 3) — port of
//! `src/server/utils/request-origin.ts`, applied to
//! `POST`/`PUT`/`PATCH`/`DELETE` only (`app.ts:238-240`).
//!
//! Rules, in Bun's order:
//! 1. `Sec-Fetch-Site` present and not exactly `same-origin` → refuse.
//! 2. `Origin` present: `null` → refuse; malformed → refuse; origin
//!    unequal to the request URL's origin → refuse; else accept
//!    (Referer is not consulted).
//! 3. `Referer` present: malformed → refuse; origin unequal → refuse;
//!    else accept.
//! 4. No browser headers (CLI/automation) → accept. The Host allowlist
//!    is what covers the rebinding shape this branch cannot see.

use crate::core::error::forbidden_response;
use crate::http::middleware::host::is_unsafe_method;
use axum::{
  body::Body,
  extract::Request,
  http::{header, Uri},
  middleware::Next,
  response::Response,
};

/// The origin (`scheme://host[:port]`) of an absolute URL string, or
/// `None` when malformed — Bun's `new URL(value).origin` (`"null"` for
/// non-special schemes; RTWiki only ever compares http/https loopback
/// origins, and a non-http(s) value simply never equals the request
/// origin, which is the same refusal outcome).
pub fn origin_of(url: &str) -> Option<String> {
  let (scheme, rest) = url.split_once("://")?;
  if scheme.is_empty()
    || !scheme
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    || !scheme
      .chars()
      .next()
      .is_some_and(|c| c.is_ascii_alphabetic())
  {
    return None;
  }
  let scheme = scheme.to_lowercase();
  // Authority ends at the first path/query/fragment delimiter.
  let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
  let authority = &rest[..authority_end];
  // Whitespace anywhere in the authority makes it malformed (a URL
  // parser refuses it); checked before userinfo so an authority like
  // `[invalid URL] bar` cannot slip through as a "host".
  if authority.is_empty() || authority.chars().any(char::is_whitespace) {
    return None;
  }
  // Userinfo (`http://user@host`) is dropped: the origin host is what
  // follows the last `@`. An empty hostport after `@` (`http://user@`)
  // is malformed.
  let hostport = match authority.rsplit_once('@') {
    Some((_, hostport)) => hostport,
    None => authority,
  };
  if hostport.is_empty() {
    return None;
  }
  Some(format!(
    "{scheme}://{}",
    normalize_authority(hostport, &scheme)
  ))
}

/// Lowercases the host and drops a default port (80/http, 443/https),
/// matching URL-origin serialisation.
fn normalize_authority(authority: &str, scheme: &str) -> String {
  // IPv6 literal: [::1]:8080
  if let Some(rest) = authority.strip_prefix('[') {
    if let Some(close) = rest.find(']') {
      let host = &rest[..close];
      let after = &rest[close + 1..];
      let port = after.strip_prefix(':');
      let host_lc = host.to_lowercase();
      return match port {
        Some(p) if is_default_port(scheme, p) => format!("[{host_lc}]"),
        Some(p) if !p.is_empty() => format!("[{host_lc}]:{p}"),
        _ => format!("[{host_lc}]"),
      };
    }
  }
  match authority.rsplit_once(':') {
    Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
      let host_lc = host.to_lowercase();
      if is_default_port(scheme, port) {
        host_lc
      } else {
        format!("{host_lc}:{port}")
      }
    }
    _ => authority.to_lowercase(),
  }
}

fn is_default_port(scheme: &str, port: &str) -> bool {
  (scheme == "http" && port == "80") || (scheme == "https" && port == "443")
}

/// The request's own origin, derived from its URL (`new URL(req.url)`).
/// Axum requests in-process may carry an origin-form URI (`/api/pages`);
/// then the authority comes from the `Host` header and the scheme
/// defaults to `http`, which is the only scheme this server speaks.
pub fn request_origin(uri: &Uri, host_header: Option<&str>) -> String {
  if let (Some(scheme), Some(authority)) = (uri.scheme(), uri.authority()) {
    let scheme = scheme.as_str().to_lowercase();
    return format!(
      "{scheme}://{}",
      normalize_authority(authority.as_str(), &scheme)
    );
  }
  let authority = host_header.unwrap_or("");
  format!("http://{}", normalize_authority(authority, "http"))
}

/// Port of `isSameOrigin(req)` (`request-origin.ts:16-44`).
///
/// A header that is present but not valid UTF-8 fails closed: it is
/// indistinguishable from a hostile value, so it is refused rather
/// than skipped (`to_str().ok()` would have treated it as absent).
pub fn is_same_origin(req: &Request<Body>) -> bool {
  let headers = req.headers();
  if let Some(value) = headers.get("sec-fetch-site") {
    let fetch_site = match value.to_str() {
      Ok(text) => text,
      Err(_) => return false,
    };
    if fetch_site != "same-origin" {
      return false;
    }
  }
  let host_header = headers.get(header::HOST).and_then(|v| v.to_str().ok());
  let request_origin = request_origin(req.uri(), host_header);

  if let Some(value) = headers.get(header::ORIGIN) {
    let origin = match value.to_str() {
      Ok(text) => text,
      Err(_) => return false,
    };
    if origin == "null" {
      return false;
    }
    return match origin_of(origin) {
      Some(parsed) => parsed == request_origin,
      None => false,
    };
  }

  if let Some(value) = headers.get(header::REFERER) {
    let referer = match value.to_str() {
      Ok(text) => text,
      Err(_) => return false,
    };
    return match origin_of(referer) {
      Some(parsed) => parsed == request_origin,
      None => false,
    };
  }

  true // CLI/automation path
}

/// The same-origin middleware (`app.ts:238-240`): unsafe methods only;
/// `GET`/`HEAD`/`OPTIONS` pass untouched. Rejection is the same 403
/// body as the Host guard.
pub async fn origin_guard(req: Request<Body>, next: Next) -> Response {
  if is_unsafe_method(req.method().as_str()) && !is_same_origin(&req) {
    return forbidden_response();
  }
  next.run(req).await
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::http::{HeaderValue, Request as HttpRequest};

  fn request(uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = HttpRequest::builder().method("POST").uri(uri);
    for (name, value) in headers {
      builder = builder.header(*name, *value);
    }
    builder.body(Body::empty()).expect("build request")
  }

  /// A request carrying a header value built from raw bytes, for values
  /// that are legal header bytes but not valid UTF-8.
  fn request_with_bytes(uri: &str, name: &str, value: &[u8]) -> Request<Body> {
    let header_value = HeaderValue::from_bytes(value).expect("valid header bytes");
    HttpRequest::builder()
      .method("POST")
      .uri(uri)
      .header(name, header_value)
      .body(Body::empty())
      .expect("build request")
  }

  const URL: &str = "http://127.0.0.1:8080/api/pages";

  #[test]
  fn origin_rules() {
    // CLI path: no browser headers.
    assert!(is_same_origin(&request(URL, &[])));
    // Exact same origin.
    assert!(is_same_origin(&request(
      URL,
      &[("origin", "http://127.0.0.1:8080")]
    )));
    // Foreign origin.
    assert!(!is_same_origin(&request(
      URL,
      &[("origin", "https://attacker.example")]
    )));
    // Opaque origin.
    assert!(!is_same_origin(&request(URL, &[("origin", "null")])));
    // Malformed origin.
    assert!(!is_same_origin(&request(URL, &[("origin", "not a url")])));
    // Sec-Fetch-Site wins over a matching Origin.
    assert!(!is_same_origin(&request(
      URL,
      &[
        ("origin", "http://127.0.0.1:8080"),
        ("sec-fetch-site", "cross-site"),
      ]
    )));
    assert!(is_same_origin(&request(
      URL,
      &[("sec-fetch-site", "same-origin")]
    )));
    // Referer fallback (no Origin).
    assert!(is_same_origin(&request(
      URL,
      &[("referer", "http://127.0.0.1:8080/pages/1")]
    )));
    assert!(!is_same_origin(&request(
      URL,
      &[("referer", "https://attacker.example/x")]
    )));
    assert!(!is_same_origin(&request(URL, &[("referer", ":::")])));
    // Origin present short-circuits Referer (Bun returns true).
    assert!(is_same_origin(&request(
      URL,
      &[
        ("origin", "http://127.0.0.1:8080"),
        ("referer", "https://attacker.example/x"),
      ]
    )));
  }

  #[test]
  fn origin_normalisation() {
    assert_eq!(
      origin_of("http://127.0.0.1:8080/api/pages?q=1"),
      Some("http://127.0.0.1:8080".to_string())
    );
    assert_eq!(
      origin_of("http://LOCALHOST:80/x"),
      Some("http://localhost".to_string())
    );
    assert_eq!(
      origin_of("https://Example.COM:443/"),
      Some("https://example.com".to_string())
    );
    assert_eq!(
      origin_of("http://[::1]:8080/x"),
      Some("http://[::1]:8080".to_string())
    );
    assert_eq!(origin_of("not a url"), None);
    assert_eq!(origin_of(""), None);
  }

  #[test]
  fn origin_rejects_malformed_authorities() {
    // No scheme: not an absolute URL.
    assert_eq!(origin_of("[invalid URL] bar"), None);
    // Whitespace inside the authority is malformed, even when the rest of
    // the URL looks parseable. (The whitespace must actually be in the
    // authority, before the first `/`, `?` or `#`.)
    assert_eq!(origin_of("https://[invalid URL] bar"), None);
    assert_eq!(origin_of("http://127.0.0.1 :8080/x"), None);
    assert_eq!(
      origin_of("https://www.google.com :443/search?q=http://127.0.0.1:8080"),
      None
    );
    // Empty host after userinfo.
    assert_eq!(origin_of("http://user@"), None);
    assert_eq!(origin_of("http://@"), None);
    // Userinfo itself is still dropped, not refused.
    assert_eq!(
      origin_of("http://user:pass@Example.com:80/x"),
      Some("http://example.com".to_string())
    );
  }

  #[test]
  fn non_utf8_browser_headers_fail_closed() {
    // 0xFF is a legal header byte (obs-text) but never valid UTF-8, so
    // these values are present-but-unreadable: they must be refused, not
    // treated as absent.
    assert!(!is_same_origin(&request_with_bytes(
      URL,
      "origin",
      b"http://ex\xffample.com"
    )));
    assert!(!is_same_origin(&request_with_bytes(
      URL,
      "referer",
      b"http://ex\xffample.com/x"
    )));
    assert!(!is_same_origin(&request_with_bytes(
      URL,
      "sec-fetch-site",
      b"same-origin\xff"
    )));
    // Absence still takes the CLI path.
    assert!(is_same_origin(&request(URL, &[])));
  }
}
