use super::*;

/// The inline pre-paint theme `<style>` payload, for cache assertions.
fn extract_style(html: &str) -> Option<&str> {
  let start = html.find("<style>")? + "<style>".len();
  let end = html[start..].find("</style>")? + start;
  Some(&html[start..end])
}

/// Sets a file's mtime (used to prove the theme cache is mtime-keyed).
fn set_modified(path: &std::path::Path, time: std::time::SystemTime) {
  std::fs::OpenOptions::new()
    .write(true)
    .open(path)
    .expect("open for mtime")
    .set_modified(time)
    .expect("set mtime");
}

// ---------------------------------------------------------------------------
// Static serving
// ---------------------------------------------------------------------------

#[tokio::test]
async fn static_index_nonce_bootstrap_and_freshness() {
  let fx = make_fixture(true);
  let first = get(&fx.router, "/").await;
  assert_eq!(first.status, StatusCode::OK);
  assert_eq!(
    header_str(&first, "content-type"),
    Some("text/html; charset=utf-8")
  );
  assert_eq!(header_str(&first, "cache-control"), Some("no-store"));
  assert_eq!(header_str(&first, "content-security-policy"), None);
  let nonce1 = extract_meta_nonce(&first.body).expect("meta nonce present");
  assert!(!nonce1.is_empty());
  // The pre-paint bootstrap script carries the same request nonce.
  assert!(
    first.body.contains(&format!("nonce=\"{nonce1}\"")),
    "bootstrap script must carry the meta nonce: {}",
    first.body
  );
  assert!(first.body.contains("<style>"), "bootstrap style present");
  assert!(
    first.body.contains("<title>RTWiki</title>"),
    "document intact"
  );

  let second = get(&fx.router, "/").await;
  let nonce2 = extract_meta_nonce(&second.body).expect("meta nonce present");
  assert_ne!(nonce1, nonce2, "nonces are fresh per request");
}

#[tokio::test]
async fn theme_bootstrap_cache_reuses_and_invalidates() {
  let fx = make_fixture(true);
  let theme_path = fx.web_dir.join("themes").join("default.json");
  let original_mtime = std::fs::metadata(&theme_path)
    .expect("theme metadata")
    .modified()
    .expect("theme mtime");

  // 1. First navigation builds and caches the bootstrap (light blue[6]).
  let first = get(&fx.router, "/").await;
  let first_style = extract_style(&first.body)
    .expect("bootstrap style")
    .to_string();
  assert!(
    first_style.contains("--mantine-primary-color-filled:#228be6"),
    "blue[6] expected: {first_style}"
  );

  // 2. Same cache key: the content changed but the mtime was restored, so
  //    the cached bootstrap is reused and the nonce still differs.
  std::fs::write(&theme_path, TEAL_THEME).expect("rewrite theme");
  set_modified(&theme_path, original_mtime);
  let second = get(&fx.router, "/").await;
  assert_eq!(
    extract_style(&second.body),
    Some(first_style.as_str()),
    "an unchanged (theme id, scheme, mtimes) key must reuse the bootstrap"
  );
  assert_ne!(
    extract_meta_nonce(&first.body),
    extract_meta_nonce(&second.body),
    "nonces stay per-request even on a cache hit"
  );

  // 3. An appearance PUT invalidates explicitly, so the teal definition
  //    now takes effect although the key components are unchanged.
  let res = send(
    &fx.router,
    Method::PUT,
    &format!("{ORIGIN}/api/settings/appearance"),
    &[
      ("host", HOST),
      ("origin", ORIGIN),
      ("content-type", "application/json"),
    ],
    r#"{"themeId":"default"}"#,
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let third = get(&fx.router, "/").await;
  let third_style = extract_style(&third.body).expect("bootstrap style");
  assert_ne!(
    third_style,
    first_style.as_str(),
    "appearance PUT must invalidate"
  );
  assert!(
    third_style.contains("--mantine-primary-color-filled:#12b886"),
    "teal[6] expected after invalidation: {third_style}"
  );

  // 4. A changed theme-file mtime invalidates on its own.
  std::fs::write(&theme_path, VIOLET_THEME).expect("rewrite theme");
  set_modified(
    &theme_path,
    original_mtime + std::time::Duration::from_secs(10),
  );
  let fourth = get(&fx.router, "/").await;
  let fourth_style = extract_style(&fourth.body).expect("bootstrap style");
  assert_ne!(fourth_style, third_style, "changed mtime must invalidate");
  assert!(
    fourth_style.contains("--mantine-primary-color-filled:#7950f2"),
    "violet[6] expected: {fourth_style}"
  );
}

#[tokio::test]
async fn static_head_has_headers_and_no_body() {
  let fx = make_fixture(true);
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::OK);
  assert_eq!(get_res.body, "console.log(\"app\")");

  let head_res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/assets/app.js"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(head_res.status, StatusCode::OK);
  assert_eq!(head_res.body, "", "HEAD must not return a body");
  assert_eq!(
    header_str(&head_res, "content-type"),
    header_str(&get_res, "content-type")
  );
  assert_eq!(
    header_str(&head_res, "cache-control"),
    header_str(&get_res, "cache-control")
  );
  assert_eq!(
    header_str(&head_res, "content-length"),
    header_str(&get_res, "content-length"),
    "HEAD carries the same Content-Length as GET without reading the file"
  );
  assert_eq!(header_str(&head_res, "content-length"), Some("18"));
}

/// Proves HEAD resolves headers from metadata only: while the asset is held
/// with an exclusive Windows handle (share mode `0`), `metadata` still
/// succeeds but `File::open` fails. HEAD must answer 200 with the usual
/// headers; GET must fail; after the lock is released GET serves again.
#[cfg(windows)]
#[tokio::test]
async fn static_head_does_not_open_the_file() {
  use std::os::windows::fs::OpenOptionsExt;

  let fx = make_fixture(true);
  let path = fx.web_dir.join("assets").join("app.js");
  let lock = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&path)
    .expect("exclusive handle on the asset");

  let head_res = send(
    &fx.router,
    Method::HEAD,
    &format!("{ORIGIN}/assets/app.js"),
    &[("host", HOST)],
    "",
  )
  .await;
  assert_eq!(head_res.status, StatusCode::OK, "{}", head_res.body);
  assert_eq!(head_res.body, "", "HEAD must not return a body");
  assert_eq!(
    header_str(&head_res, "content-type"),
    Some("text/javascript; charset=utf-8")
  );
  assert_eq!(
    header_str(&head_res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );
  assert_eq!(header_str(&head_res, "content-length"), Some("18"));

  // GET needs to open the file for streaming, which the lock denies.
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::INTERNAL_SERVER_ERROR);

  drop(lock);
  let get_res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(get_res.status, StatusCode::OK);
  assert_eq!(get_res.body, "console.log(\"app\")");
}

#[tokio::test]
async fn static_assets_fallback_and_404() {
  let fx = make_fixture(true);

  let res = get(&fx.router, "/assets/app.js").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(res.body, "console.log(\"app\")");
  assert_eq!(
    header_str(&res, "content-type"),
    Some("text/javascript; charset=utf-8")
  );
  assert_eq!(
    header_str(&res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );
  assert!(!res.body.contains("rtwiki-preview-nonce"));

  // SPA fallback (extensionless) serves index with a nonce.
  let res = get(&fx.router, "/pages/deep/route").await;
  assert_eq!(res.status, StatusCode::OK);
  assert!(extract_meta_nonce(&res.body).is_some());

  // Missing asset with an extension: 404 JSON, no fallback.
  let res = get(&fx.router, "/assets/missing.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );

  // Unknown /api path: notFound body (never the SPA document).
  // (/api/pages itself is mounted since Round B; use a path no
  // feature router owns.)
  let res = get(&fx.router, "/api/definitely-not-a-route").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  assert_eq!(header_str(&res, "cache-control"), Some("no-store"));
}

#[tokio::test]
async fn static_wasm_and_fallback_content_types() {
  // Extensions outside Bun's CONTENT_TYPES map take
  // `Bun.file().type` (probed 2026-12-16): .wasm, .txt, .icc, .pfb.
  let fx = make_fixture(true);
  for (name, expected) in [
    ("app.wasm", "application/wasm"),
    ("notes.txt", "text/plain;charset=utf-8"),
    ("profile.icc", "application/vnd.iccprofile"),
    ("font.pfb", "application/x-font-type1"),
  ] {
    std::fs::write(fx.web_dir.join("assets").join(name), b"bytes").expect("asset");
    let res = get(&fx.router, &format!("/assets/{name}")).await;
    assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
    assert_eq!(header_str(&res, "content-type"), Some(expected), "{name}");
  }

  // NUL-containing paths are treated as missing (Bun's existsSync
  // is false; path.join does not throw): an extension still 404s,
  // an extensionless path still falls back to the SPA document.
  let res = get(&fx.router, "/%00.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = get(&fx.router, "/%00").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert!(extract_meta_nonce(&res.body).is_some());
}

#[tokio::test]
async fn static_traversal_malformed_and_missing_dist() {
  let fx = make_fixture(true);
  let res = get(&fx.router, "/%2e%2e/package.json").await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(
    json_body(&res),
    json!({"error": "Forbidden", "code": "forbidden"})
  );

  let res = get(&fx.router, "/%ZZ").await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    json_body(&res),
    json!({"error": "Bad request", "code": "invalid_request"})
  );

  // Missing dist dir: no index to fall back to -> 404 JSON.
  let missing = make_fixture(false);
  let res = get(&missing.router, "/").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    json_body(&res),
    json!({"error": "Not found", "code": "not_found"})
  );
  let res = get(&missing.router, "/assets/app.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn compiler_worker_csp() {
  let fx = make_fixture(true);
  std::fs::write(
    fx.web_dir.join("render-compiler-worker.js"),
    "console.log(\"worker\")",
  )
  .expect("worker file");
  let res = get(&fx.router, "/render-compiler-worker.js").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some("default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'")
  );
  assert_eq!(
    header_str(&res, "cache-control"),
    Some("public, max-age=31536000, immutable")
  );

  // Missing worker file: 404 still carries the narrow CSP (Bun's
  // setter middleware runs before static serving).
  let missing = make_fixture(true);
  let res = get(&missing.router, "/render-compiler-worker.js").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(
    header_str(&res, "content-security-policy"),
    Some("default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'none'; worker-src 'none'")
  );
}
