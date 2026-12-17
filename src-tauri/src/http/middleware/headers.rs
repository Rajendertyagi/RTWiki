//! Security headers, the `/api/*` cache gap-filler, the per-request
//! preview nonce and the per-response document CSP (Phase 4 tasks 1, 5).
//!
//! Ports, in Bun registration order (`src/server/app.ts`):
//! 1. the `DOCUMENT_CSP_KEY` post-middleware (`app.ts:153-157`) — here
//!    [`document_csp_middleware`], the outermost layer, promoting a
//!    [`DocumentCsp`] response extension to the header after every
//!    other layer has run;
//! 2. the nonce middleware (`app.ts:167-170`) — here
//!    [`nonce_middleware`], generating the per-request nonce the static
//!    layer injects into the SPA document;
//! 3. `secureHeaders` (`app.ts:91-99,172`) — here
//!    [`security_headers_middleware`] with Hono's defaults plus the
//!    app.ts overrides and NO main-app CSP (ADR-046);
//! 4. the `/api/*` `Cache-Control: no-store` gap-filler
//!    (`app.ts:203-208`) — here [`api_cache_middleware`], registered
//!    before (outside) the Host guard so refused requests carry it too.

use axum::{
  body::Body,
  extract::Request,
  http::{
    header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY},
    HeaderMap, HeaderName, HeaderValue,
  },
  middleware::Next,
  response::Response,
};

/// Context key a route uses to ask for a stricter per-response CSP
/// (`DOCUMENT_CSP_KEY`, `src/server/utils/document-csp.ts:10`). The Rust
/// carrier is the [`DocumentCsp`] response extension; the constant is
/// kept so the Bun name has exactly one documented counterpart.
pub const DOCUMENT_CSP_KEY: &str = "rtwikiDocumentCsp";

/// Narrow CSP for the dedicated Render Note compiler worker
/// (`RENDER_COMPILER_WORKER_CSP`, `app.ts:77-82`): WASM compilation
/// needs `wasm-unsafe-eval` on this one same-origin worker response only.
pub const RENDER_COMPILER_WORKER_CSP: &str =
  "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'";

/// A per-response CSP requested by a handler (the `DOCUMENT_CSP_KEY`
/// context value). [`document_csp_middleware`] promotes it to the
/// `Content-Security-Policy` header after `secureHeaders` has run, so
/// the route's policy is the one that survives — the load-bearing
/// ordering `app.ts:139-152` documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentCsp(pub String);

/// Attaches a per-response document CSP to a handler's response.
pub fn with_document_csp(mut response: Response, csp: impl Into<String>) -> Response {
  response.extensions_mut().insert(DocumentCsp(csp.into()));
  response
}

/// The per-request preview nonce (`secureHeadersNonce` in Bun). The
/// static layer reads it from request extensions and injects it into
/// the SPA document as `<meta name="rtwiki-preview-nonce">` plus the
/// nonced theme-bootstrap script (`static.ts:36,68-77,112-128`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewNonce(pub String);

/// Hono `secureHeaders` defaults with the `app.ts:91-99` overrides
/// (`xFrameOptions: 'DENY'`, `referrerPolicy: 'no-referrer'`,
/// `permissionsPolicy: {geolocation, microphone, camera}` all empty).
/// `crossOriginEmbedderPolicy` defaults false in Hono and stays absent;
/// no `contentSecurityPolicy` option is passed, so no CSP header is
/// sent (ADR-046). Values are Hono's `HEADERS_MAP` defaults
/// (`hono/dist/middleware/secure-headers/secure-headers.js:3-16`),
/// parsed once into static names/values instead of per response.
pub const SECURITY_HEADERS: [(HeaderName, HeaderValue); 12] = [
  (
    HeaderName::from_static("cross-origin-resource-policy"),
    HeaderValue::from_static("same-origin"),
  ),
  (
    HeaderName::from_static("cross-origin-opener-policy"),
    HeaderValue::from_static("same-origin"),
  ),
  (
    HeaderName::from_static("origin-agent-cluster"),
    HeaderValue::from_static("?1"),
  ),
  (
    HeaderName::from_static("referrer-policy"),
    HeaderValue::from_static("no-referrer"),
  ),
  (
    HeaderName::from_static("strict-transport-security"),
    HeaderValue::from_static("max-age=15552000; includeSubDomains"),
  ),
  (
    HeaderName::from_static("x-content-type-options"),
    HeaderValue::from_static("nosniff"),
  ),
  (
    HeaderName::from_static("x-dns-prefetch-control"),
    HeaderValue::from_static("off"),
  ),
  (
    HeaderName::from_static("x-download-options"),
    HeaderValue::from_static("noopen"),
  ),
  (
    HeaderName::from_static("x-frame-options"),
    HeaderValue::from_static("DENY"),
  ),
  (
    HeaderName::from_static("x-permitted-cross-domain-policies"),
    HeaderValue::from_static("none"),
  ),
  (
    HeaderName::from_static("x-xss-protection"),
    HeaderValue::from_static("0"),
  ),
  (
    HeaderName::from_static("permissions-policy"),
    HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
  ),
];

/// Base64 (standard alphabet, padded) — Hono's `encodeBase64` of the
/// 16 random nonce bytes (`secure-headers.js:34-38`).
pub fn base64_encode(bytes: &[u8]) -> String {
  const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
  for chunk in bytes.chunks(3) {
    let b0 = chunk[0] as u32;
    let b1 = *chunk.get(1).unwrap_or(&0) as u32;
    let b2 = *chunk.get(2).unwrap_or(&0) as u32;
    let triple = (b0 << 16) | (b1 << 8) | b2;
    out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
    out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
    out.push(if chunk.len() > 1 {
      ALPHABET[(triple >> 6) as usize & 63] as char
    } else {
      '='
    });
    out.push(if chunk.len() > 2 {
      ALPHABET[triple as usize & 63] as char
    } else {
      '='
    });
  }
  out
}

/// A fresh per-request nonce: 16 random bytes, base64 (`NONCE`).
pub fn generate_nonce() -> String {
  base64_encode(uuid::Uuid::new_v4().as_bytes())
}

/// Outermost layer (`app.ts:153-157`): after the handler and every
/// inner layer have run, a requested document CSP replaces any
/// `Content-Security-Policy` header.
pub async fn document_csp_middleware(req: Request<Body>, next: Next) -> Response {
  let mut response = next.run(req).await;
  if let Some(DocumentCsp(csp)) = response.extensions().get::<DocumentCsp>().cloned() {
    if let Ok(value) = HeaderValue::from_str(&csp) {
      response
        .headers_mut()
        .insert(CONTENT_SECURITY_POLICY, value);
    }
  }
  response
}

/// Nonce layer (`app.ts:167-170`): generates the request nonce before
/// any handler runs and carries it in request extensions.
pub async fn nonce_middleware(mut req: Request<Body>, next: Next) -> Response {
  req.extensions_mut().insert(PreviewNonce(generate_nonce()));
  next.run(req).await
}

/// `secureHeaders` layer (`app.ts:172`): sets the retained headers
/// after `next()` with overwrite semantics (Hono's default), and
/// removes `X-Powered-By`. No CSP is ever set here (ADR-046).
pub async fn security_headers_middleware(req: Request<Body>, next: Next) -> Response {
  let mut response = next.run(req).await;
  for (name, value) in SECURITY_HEADERS {
    response.headers_mut().insert(name, value);
  }
  response.headers_mut().remove("x-powered-by");
  response
}

/// Whether the `/api/*` gap-filler applies: path under `/api/` and no
/// `Cache-Control` already set by the handler (`app.ts:203-208`).
/// Scoped to `/api/*` (not `*`) because the SPA document and hashed
/// assets set their own opposite policies in the static layer.
pub fn should_fill_api_no_store(path: &str, headers: &HeaderMap) -> bool {
  path.starts_with("/api/") && !headers.contains_key(CACHE_CONTROL)
}

/// The `/api/*` cache layer (`app.ts:203-208`): fills
/// `Cache-Control: no-store` after `next()` only when absent, so a
/// route with a deliberate policy (attachments answer
/// `private, no-cache`) keeps it. Registered outside the Host guard so
/// a refused request carries it too.
pub async fn api_cache_middleware(req: Request<Body>, next: Next) -> Response {
  let path = req.uri().path().to_string();
  let mut response = next.run(req).await;
  if should_fill_api_no_store(&path, response.headers()) {
    response
      .headers_mut()
      .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
  }
  response
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn nonce_is_16_random_bytes_base64() {
    let first = generate_nonce();
    let second = generate_nonce();
    assert_eq!(first.len(), 24, "16 bytes -> 24 base64 chars: {first}");
    assert!(first.ends_with("=="), "padded: {first}");
    assert_ne!(first, second);
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
  }

  #[test]
  fn api_no_store_fill_scope() {
    let mut headers = HeaderMap::new();
    assert!(should_fill_api_no_store("/api/pages", &headers));
    assert!(!should_fill_api_no_store("/health", &headers));
    assert!(!should_fill_api_no_store("/openapi.json", &headers));
    assert!(!should_fill_api_no_store("/api", &headers));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    assert!(!should_fill_api_no_store("/api/attachments/x", &headers));
  }

  #[test]
  fn security_headers_table_matches_hono_defaults() {
    let table = SECURITY_HEADERS;
    let pairs: Vec<(&str, &str)> = table
      .iter()
      .map(|(name, value)| (name.as_str(), value.to_str().expect("static value")))
      .collect();
    assert_eq!(pairs.len(), 12);
    for expected in [
      ("cross-origin-resource-policy", "same-origin"),
      ("cross-origin-opener-policy", "same-origin"),
      ("origin-agent-cluster", "?1"),
      ("referrer-policy", "no-referrer"),
      (
        "strict-transport-security",
        "max-age=15552000; includeSubDomains",
      ),
      ("x-content-type-options", "nosniff"),
      ("x-dns-prefetch-control", "off"),
      ("x-download-options", "noopen"),
      ("x-frame-options", "DENY"),
      ("x-permitted-cross-domain-policies", "none"),
      ("x-xss-protection", "0"),
      (
        "permissions-policy",
        "geolocation=(), microphone=(), camera=()",
      ),
    ] {
      assert!(pairs.contains(&expected), "{expected:?} missing");
    }
    // ADR-046: no main-app CSP in this table.
    assert!(!pairs
      .iter()
      .any(|(name, _)| *name == "content-security-policy"));
  }

  #[test]
  fn worker_csp_is_the_bun_policy() {
    assert_eq!(
      RENDER_COMPILER_WORKER_CSP,
      "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'"
    );
    assert_eq!(DOCUMENT_CSP_KEY, "rtwikiDocumentCsp");
  }
}
