//! Unit tests for the static-serving helpers and the theme bootstrap.

use super::serving::{
  asset_response, inject_nonce_meta, is_hashed_asset_path, is_inside_root, normalize_path,
  percent_decode,
};
use super::theme_css::build_theme_bootstrap;
use crate::core::state::ThemeBootstrapCache;
use axum::body::Body;
use axum::http::header;
use std::path::Path;
use std::time::{Duration, SystemTime};

#[test]
fn bootstrap_cache_is_keyed_and_invalidatable() {
  let cache = ThemeBootstrapCache::default();
  let mtime = SystemTime::UNIX_EPOCH;
  assert!(cache
    .get("default", "light", Some(mtime), Some(mtime))
    .is_none());

  cache.insert(
    "default",
    "light",
    Some(mtime),
    Some(mtime),
    "script".to_string(),
    "style".to_string(),
  );
  // Same key: reused.
  assert_eq!(
    cache.get("default", "light", Some(mtime), Some(mtime)),
    Some(("script".to_string(), "style".to_string()))
  );
  // Any key component differing is a miss.
  assert!(cache
    .get("other", "light", Some(mtime), Some(mtime))
    .is_none());
  assert!(cache
    .get("default", "dark", Some(mtime), Some(mtime))
    .is_none());
  assert!(cache.get("default", "light", None, Some(mtime)).is_none());
  assert!(cache
    .get(
      "default",
      "light",
      Some(mtime + Duration::from_secs(1)),
      Some(mtime)
    )
    .is_none());
  // An appearance change clears it explicitly.
  cache.invalidate();
  assert!(cache
    .get("default", "light", Some(mtime), Some(mtime))
    .is_none());
}

#[test]
fn percent_decoding_is_strict() {
  assert_eq!(percent_decode("/a%20b").unwrap(), "/a b");
  assert_eq!(percent_decode("/a+b").unwrap(), "/a+b");
  assert!(percent_decode("/%ZZ").is_err());
  assert!(percent_decode("/%2").is_err());
  assert!(percent_decode("/%FF").is_err());
}

#[test]
fn traversal_check_matches_bun() {
  let root = normalize_path(Path::new("/web"));
  assert!(is_inside_root(
    &normalize_path(Path::new("/web/index.html")),
    &root
  ));
  assert!(!is_inside_root(
    &normalize_path(Path::new("/web/../secret")),
    &root
  ));
  assert!(!is_inside_root(&root, &root));
  assert!(!is_inside_root(
    &normalize_path(Path::new("/web/..foo/x")),
    &root
  ));
}

#[test]
fn nonce_injection_points() {
  let html = "<html><head><title>t</title></head><body></body></html>";
  let out = inject_nonce_meta(html, "abc+/=").unwrap();
  assert!(out.contains("<meta name=\"rtwiki-preview-nonce\" content=\"abc+/=\"></head>"));
  assert_eq!(inject_nonce_meta("<html></html>", "x"), None);
}

#[tokio::test]
async fn bootstrap_theme_values_match_web_sources() {
  // Theme JSON copied verbatim from `src/web/themes/{classic-indigo,
  // warm-stone}.json`; expected fills derive from
  // `src/web/theme/tokens.ts` (cyan[6] for classic-indigo dark,
  // teal[5] for warm-stone dark) and the 260px min-width from
  // `src/web/config/index.ts:162`.
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-bootstrap-test-theme-values-{}",
    uuid::Uuid::new_v4()
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("theme dir");
  std::fs::write(
    dir.join("classic-indigo.json"),
    r#"{"schemaVersion":1,"id":"classic-indigo","name":"Classic Indigo","primaryColor":"accent","primaryShade":{"light":7,"dark":6},"accent":{"light":"indigo","dark":"cyan"}}"#,
  )
  .expect("classic-indigo theme");
  std::fs::write(
    dir.join("warm-stone.json"),
    r##"{"schemaVersion":1,"id":"warm-stone","name":"Warm Stone","primaryColor":"teal","primaryShade":{"light":9,"dark":5},"colors":{"gray":["#fafaf9","#f5f5f4","#e7e5e4","#d6d3d1","#a8a29e","#78716c","#57534e","#44403c","#292524","#1c1917"],"dark":["#fafaf9","#e7e5e4","#d6d3d1","#a8a29e","#78716c","#57534e","#44403c","#292524","#1c1917","#0c0a09"]}}"##,
  )
  .expect("warm-stone theme");
  std::fs::write(
    dir.join("default.json"),
    r#"{"schemaVersion":1,"id":"default","name":"Default","primaryColor":"blue"}"#,
  )
  .expect("default theme");

  let classic = build_theme_bootstrap(&dir, "classic-indigo", "dark", &|_, _| {})
    .await
    .expect("classic-indigo bootstrap");
  // Dark accent is cyan at shade 6: tokens.ts BUILTIN_CYAN_TUPLE[6].
  assert!(
    classic
      .style
      .contains("--mantine-primary-color-filled:#15aabf"),
    "classic-indigo dark primary fill must be cyan[6] #15aabf: {}",
    classic.style
  );
  assert!(
    classic
      .style
      .contains("--rtwiki-status-bar-info-min-width:260px"),
    "status-bar info min-width must be 260px (config/index.ts:162): {}",
    classic.style
  );

  let warm = build_theme_bootstrap(&dir, "warm-stone", "dark", &|_, _| {})
    .await
    .expect("warm-stone bootstrap");
  // Dark primary is teal at shade 5: tokens.ts BUILTIN_TEAL_TUPLE[5].
  assert!(
    warm
      .style
      .contains("--mantine-primary-color-filled:#20c997"),
    "warm-stone dark primary fill must be teal[5] #20c997: {}",
    warm.style
  );

  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_control_scoped_to_hashed_assets() {
  // Content-hashed Vite assets under `assets/` receive immutable caching.
  assert!(is_hashed_asset_path("assets/index-B7k2M9xQ.js"));
  assert!(is_hashed_asset_path("assets/chunk-Y2CYZVJY-DsF7k-Jl.js"));
  assert!(is_hashed_asset_path("assets/advancedFormat-CA08J_Ae.js"));
  assert!(is_hashed_asset_path("assets/nested/chunk-A1b2C3d4.css"));

  // Unhashed files inside `assets/` must never receive immutable caching.
  assert!(!is_hashed_asset_path("assets/config.js"));
  assert!(!is_hashed_asset_path("assets/app.js"));
  assert!(!is_hashed_asset_path("assets/nested/style.css"));
  assert!(!is_hashed_asset_path("assets/my-settings.js"));
  assert!(!is_hashed_asset_path("assets/chunk-123.css"));
  assert!(!is_hashed_asset_path("assets/-A1b2C3d4.js"));
  assert!(!is_hashed_asset_path("assets/noext-A1b2C3d4"));

  // Non-`assets/` paths must never receive immutable caching.
  assert!(!is_hashed_asset_path("render-compiler.worker.js"));
  assert!(!is_hashed_asset_path("vendor/dictionaries/en_US.aff"));
  assert!(!is_hashed_asset_path("favicon.ico"));
  assert!(!is_hashed_asset_path("assets"));
  assert!(!is_hashed_asset_path("my-assets/index-B7k2M9xQ.js"));

  let hashed = asset_response(Body::empty(), "application/javascript", 0, true);
  assert_eq!(
    hashed
      .headers()
      .get(header::CACHE_CONTROL)
      .and_then(|v| v.to_str().ok()),
    Some("public, max-age=31536000, immutable")
  );

  let unhashed = asset_response(Body::empty(), "application/javascript", 0, false);
  assert_eq!(
    unhashed
      .headers()
      .get(header::CACHE_CONTROL)
      .and_then(|v| v.to_str().ok()),
    Some("no-cache")
  );
}
