use super::*;

// ---------------------------------------------------------------------------
// Host allowlist
// ---------------------------------------------------------------------------

#[test]
fn host_allowlist_unit_matrix() {
  // Mirrors tests/request-host.test.ts.
  for host in [
    "127.0.0.1",
    "127.0.0.1:8080",
    "localhost",
    "LOCALHOST:8080",
    "[::1]:8080",
    "127.0.0.2",
    "127.1.2.3:9999",
    "::1",
    "[anything]",
  ] {
    assert!(is_allowed_host(Some(host), "127.0.0.1"), "{host} allowed");
  }
  for host in [
    "attacker.example",
    "attacker.example:8080",
    "localhost.evil.example:8080",
    "notlocalhost",
    "127.0.0.1.evil.example",
    "::1:8080",
    "::2",
  ] {
    assert!(!is_allowed_host(Some(host), "127.0.0.1"), "{host} refused");
  }
  assert!(is_allowed_host(None, "127.0.0.1"));
  assert!(is_allowed_host(Some(""), "127.0.0.1"));
  assert!(is_allowed_host(Some("[::1"), "127.0.0.1"));
  assert!(is_allowed_host(Some("192.168.1.50:8080"), "192.168.1.50"));
}

#[tokio::test]
async fn host_refusal_body_headers_and_cache() {
  let fx = make_fixture(true);
  // Rebinding shape on a GET (Host runs on every method).
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/api/ai/tools"),
    &[("host", "attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );
  // Registered before the guard: the refusal still carries no-store
  // (api-cache-control.test.ts) and the security headers.
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&res, "x-content-type-options"), Some("nosniff"));
  assert_eq!(header_str(&res, "x-frame-options"), Some("DENY"));
  assert_eq!(header_str(&res, "content-security-policy"), None);

  // Health with a foreign Host is refused too.
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/health"),
    &[("host", "attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);

  // Loopback spellings pass (port ignored).
  for host in ["127.0.0.1:9999", "localhost:8080", "[::1]:8080"] {
    let res = send(
      &fx.router,
      Method::GET,
      &format!("{ORIGIN}/health"),
      &[("host", host)],
      "",
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "host {host}");
  }
  // Missing Host header: fail open (no header set at all).
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/health"),
    &[],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Same-origin guard (probe: POST /api/ai/tools — passes the guard
// into the handler, which answers 404 for non-GET; a guard refusal
// is 403, so pass vs refuse is observable this round)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn origin_matrix() {
  let fx = make_fixture(true);
  let url = format!("{ORIGIN}/api/ai/tools");

  // Cross-origin POST refused.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("origin", "https://attacker.example")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );

  // Same-origin POST passes to the handler (404: POST is not GET here).
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("origin", ORIGIN)],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // No browser headers (CLI path) passes.
  let res = send(&fx.router, Method::POST, &url, &[("host", HOST)], "{}").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // GET cross-origin passes (guard is unsafe-methods only).
  let res = send(
    &fx.router,
    Method::GET,
    &format!("{ORIGIN}/health"),
    &[("host", HOST), ("origin", "https://attacker.example")],
    "",
  )
  .await;
  assert_eq!(res.status, StatusCode::OK);

  // Sec-Fetch-Site: cross-site refuses even with a matching Origin;
  // same-origin passes.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[
      ("host", HOST),
      ("origin", ORIGIN),
      ("sec-fetch-site", "cross-site"),
    ],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("sec-fetch-site", "same-origin")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Referer fallback when Origin is absent.
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("referer", "https://attacker.example/x")],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  let res = send(
    &fx.router,
    Method::POST,
    &url,
    &[("host", HOST), ("referer", &format!("{ORIGIN}/pages/1"))],
    "{}",
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);

  // Opaque and malformed Origin refuse.
  for origin in ["null", "not a url"] {
    let res = send(
      &fx.router,
      Method::POST,
      &url,
      &[("host", HOST), ("origin", origin)],
      "{}",
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN, "origin {origin}");
  }

  // PUT/PATCH/DELETE are guarded too.
  for method in [Method::PUT, Method::PATCH, Method::DELETE] {
    let res = send(
      &fx.router,
      method.clone(),
      &url,
      &[("host", HOST), ("origin", "https://attacker.example")],
      "{}",
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN, "{method}");
  }
}
