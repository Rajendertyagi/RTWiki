use super::*;

// ---------------------------------------------------------------------------
// Security headers + cache fill
// ---------------------------------------------------------------------------

#[tokio::test]
async fn security_headers_and_cache_control() {
  let fx = make_fixture(true);

  // Mirrors tests/security-headers.test.ts.
  let res = get(&fx.router, "/health").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "x-frame-options"), Some("DENY"));
  assert_eq!(header_str(&res, "referrer-policy"), Some("no-referrer"));
  assert_eq!(
    header_str(&res, "permissions-policy"),
    Some("geolocation=(), microphone=(), camera=()")
  );
  assert_eq!(header_str(&res, "content-security-policy"), None);
  // /health is outside /api/*: the gap-filler leaves it alone.
  assert_ne!(header_str(&res, "cache-control"), Some("no-store"));

  // API responses carry the filled no-store.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&res, "content-security-policy"), None);

  // Fill-if-absent predicate (handler-set policies are preserved;
  // no /api route sets one this round, so the predicate is asserted
  // directly alongside the static immutable preservation below).
  let mut headers = HeaderMap::new();
  assert!(should_fill_api_no_store("/api/pages", &headers));
  headers.insert(
    header::CACHE_CONTROL,
    axum::http::HeaderValue::from_static("private, no-cache"),
  );
  assert!(!should_fill_api_no_store("/api/attachments/x", &headers));
  assert!(!should_fill_api_no_store("/health", &HeaderMap::new()));
}
