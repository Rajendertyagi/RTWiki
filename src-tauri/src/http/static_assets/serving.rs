//! Static file serving: path normalisation, Bun's content-type map,
//! nonce injection into HTML documents and the SPA fallback handler.

use crate::core::config::{HEALTH_PATH, RENDER_COMPILER_WORKER_PATH};
use crate::core::error::{internal_error_response, json_error, not_found_response, ApiErrorCode};
use crate::core::state::AppState;
use crate::http::middleware::headers::{
  with_document_csp, PreviewNonce, RENDER_COMPILER_WORKER_CSP,
};
use axum::{
  body::Body,
  extract::{Request, State},
  http::{header, HeaderValue, Method, StatusCode},
  response::Response,
};
use serde_json::json;
use std::path::{Component, Path};
use std::sync::Arc;
use tokio_util::io::ReaderStream;

use super::theme_css::{build_theme_bootstrap, theme_cache_mtimes};

pub(super) use crate::core::config::normalize_path;

/// Bun's `CONTENT_TYPES` map (`static.ts:9-33`), verbatim, plus the
/// `Bun.file().type` fallbacks Bun uses for extensions outside that
/// map (`static.ts:229`: `CONTENT_TYPES[ext] ?? file.type`). The
/// extra entries are probed `Bun.file('x.<ext>').type` values
/// (2026-12-16): `.wasm` → `application/wasm`, `.txt` →
/// `text/plain;charset=utf-8`, `.icc` → `application/vnd.iccprofile`,
/// `.pfb` → `application/x-font-type1`. Extensionless names probe as
/// `application/octet-stream`, which is also the `None` fallback at
/// the call site.
fn content_type_for_ext(ext: &str) -> Option<&'static str> {
  Some(match ext {
    ".html" => "text/html; charset=utf-8",
    ".js" | ".mjs" | ".cjs" => "text/javascript; charset=utf-8",
    ".css" => "text/css; charset=utf-8",
    ".json" => "application/json; charset=utf-8",
    ".aff" | ".dic" => "text/plain; charset=utf-8",
    ".svg" => "image/svg+xml",
    ".png" => "image/png",
    ".jpg" | ".jpeg" => "image/jpeg",
    ".gif" => "image/gif",
    ".ico" => "image/x-icon",
    ".webp" => "image/webp",
    ".woff" => "font/woff",
    ".woff2" => "font/woff2",
    ".ttf" => "font/ttf",
    ".map" => "application/json; charset=utf-8",
    ".wasm" => "application/wasm",
    ".txt" => "text/plain;charset=utf-8",
    ".icc" => "application/vnd.iccprofile",
    ".pfb" => "application/x-font-type1",
    _ => return None,
  })
}

/// Non-executable carrier for the per-request CSP nonce (`static.ts:36`).
const PREVIEW_NONCE_META_NAME: &str = "rtwiki-preview-nonce";

fn escape_html_attribute(value: &str) -> String {
  value
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&#39;")
}

/// Injects the nonce meta before `</head>` (or after `<head>`).
/// `None` when no insertion point exists — callers serve the
/// unmodified document (`injectNonceMeta`, `static.ts:68-77`).
pub(super) fn inject_nonce_meta(html: &str, nonce: &str) -> Option<String> {
  let meta = format!(
    "<meta name=\"{PREVIEW_NONCE_META_NAME}\" content=\"{}\">",
    escape_html_attribute(nonce)
  );
  if let Some(pos) = html.find("</head>") {
    let mut out = String::with_capacity(html.len() + meta.len());
    out.push_str(&html[..pos]);
    out.push_str(&meta);
    out.push_str(&html[pos..]);
    return Some(out);
  }
  if let Some(pos) = html.find("<head>") {
    let end = pos + "<head>".len();
    let mut out = String::with_capacity(html.len() + meta.len());
    out.push_str(&html[..end]);
    out.push_str(&meta);
    out.push_str(&html[end..]);
    return Some(out);
  }
  None
}

/// Strict percent-decoding (`decodeURIComponent`, `static.ts:195-204`):
/// `%` must be followed by two hex digits and the decoded bytes must
/// be valid UTF-8, else `Err` (→ 400). `+` stays literal in a path.
pub(super) fn percent_decode(input: &str) -> Result<String, ()> {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    if bytes[i] == b'%' {
      if i + 2 >= bytes.len() {
        return Err(());
      }
      let hi = hex_value(bytes[i + 1])?;
      let lo = hex_value(bytes[i + 2])?;
      out.push((hi << 4) | lo);
      i += 3;
    } else {
      out.push(bytes[i]);
      i += 1;
    }
  }
  String::from_utf8(out).map_err(|_| ())
}

fn hex_value(b: u8) -> Result<u8, ()> {
  match b {
    b'0'..=b'9' => Ok(b - b'0'),
    b'a'..=b'f' => Ok(b - b'a' + 10),
    b'A'..=b'F' => Ok(b - b'A' + 10),
    _ => Err(()),
  }
}

/// Bun's `isInsideRoot` (`static.ts:161-169`): the relative path from
/// root must be non-empty and must not start with `..` — including a
/// literal `..foo` first segment, which Bun also rejects.
pub(super) fn is_inside_root(resolved: &Path, root: &Path) -> bool {
  if resolved == root {
    return false;
  }
  match resolved.strip_prefix(root) {
    Ok(rel) => {
      let first = rel.components().next();
      match first {
        None => false,
        Some(Component::Normal(part)) => !part.to_string_lossy().starts_with(".."),
        Some(_) => false,
      }
    }
    Err(_) => false,
  }
}

/// The extension slice Bun takes (`static.ts:228`):
/// `resolved.slice(resolved.lastIndexOf('.'))` — with no dot that is
/// the last character. Kept verbatim so content-type selection
/// cannot drift.
fn bun_extension(path: &Path) -> String {
  let text = path.to_string_lossy();
  match text.rfind('.') {
    Some(pos) => text[pos..].to_string(),
    None => text
      .chars()
      .last()
      .map(|c| c.to_string())
      .unwrap_or_default(),
  }
}

/// Builds the HTML response with nonce injection and theme
/// bootstrap (`htmlResponse`, `static.ts:85-144`). A bootstrap
/// failure logs and serves the (nonce-injected) document without
/// the bootstrap tags, exactly as Bun's catch does.
async fn html_response(
  state: &AppState,
  path: &Path,
  pathname: &str,
  nonce: Option<String>,
) -> Response {
  let bytes = match tokio::fs::read(path).await {
    Ok(bytes) => bytes,
    Err(err) => {
      state.logger.error(
        "Unexpected static-serving failure",
        &[
          ("event", json!("static_asset")),
          ("pathname", json!(pathname)),
          ("error", json!(err.to_string())),
        ],
      );
      return internal_error_response();
    }
  };
  let mut html = String::from_utf8_lossy(&bytes).into_owned();
  match &nonce {
    Some(nonce) => match inject_nonce_meta(&html, nonce) {
      Some(injected) => html = injected,
      None => {
        state.logger.error(
          "Nonce injection skipped: no head element in served HTML",
          &[
            ("event", json!("nonce_injection_skipped")),
            ("pathname", json!(pathname)),
          ],
        );
      }
    },
    None => {
      state.logger.error(
        "CSP nonce missing for HTML response",
        &[
          ("event", json!("nonce_missing")),
          ("pathname", json!(pathname)),
        ],
      );
    }
  }

  // Pre-paint theme bootstrap (static.ts:116-134). The appearance
  // settings are still read from the database on every HTML response
  // (they are part of the cache key), but the theme files are only
  // read/parsed and the CSS/script built on a cache miss: the result is
  // cached in `AppState` keyed by (theme id, colour scheme, theme-file
  // mtimes), and only the per-request nonce is injected here.
  let appearance = state.read_appearance_settings().await.unwrap_or_default();
  let (theme_mtime, default_mtime) =
    theme_cache_mtimes(&state.themes_dir, &appearance.theme_id).await;
  let bootstrap = match state.theme_bootstrap_cache.get(
    &appearance.theme_id,
    &appearance.color_scheme,
    theme_mtime,
    default_mtime,
  ) {
    Some(cached) => Some(cached),
    None => {
      let logger = state.logger.clone();
      let warn = |message: &str, error: &str| {
        logger.warn(
          message,
          &[
            ("event", json!("theme_bootstrap_fallback")),
            ("error", json!(error)),
          ],
        );
      };
      match build_theme_bootstrap(
        &state.themes_dir,
        &appearance.theme_id,
        &appearance.color_scheme,
        &warn,
      )
      .await
      {
        Ok(bootstrap) => {
          state.theme_bootstrap_cache.insert(
            &appearance.theme_id,
            &appearance.color_scheme,
            theme_mtime,
            default_mtime,
            bootstrap.script.clone(),
            bootstrap.style.clone(),
          );
          Some((bootstrap.script, bootstrap.style))
        }
        Err(error) => {
          state.logger.error(
            "Theme bootstrap failed; serving unmodified document",
            &[
              ("event", json!("theme_bootstrap_failed")),
              ("error", json!(error)),
            ],
          );
          None
        }
      }
    }
  };
  if let Some((script, style)) = bootstrap {
    let nonce_attr = match &nonce {
      Some(nonce) => format!(" nonce=\"{}\"", escape_html_attribute(nonce)),
      None => String::new(),
    };
    let tags = format!("<script{nonce_attr}>{script}</script><style>{style}</style>");
    if let Some(pos) = html.find("</head>") {
      let mut out = String::with_capacity(html.len() + tags.len());
      out.push_str(&html[..pos]);
      out.push_str(&tags);
      out.push_str(&html[pos..]);
      html = out;
    }
  }

  let mut response = Response::new(Body::from(html));
  response.headers_mut().insert(
    header::CONTENT_TYPE,
    HeaderValue::from_static("text/html; charset=utf-8"),
  );
  response
    .headers_mut()
    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
  response
}

/// True when `rel` is a Vite content-hashed asset (`assets/.../<name>-<8-char hash>.<ext>`).
/// Unhashed files inside `assets/` (e.g. `assets/config.js`) fail closed to `no-cache`.
pub(super) fn is_hashed_asset_path(rel: &str) -> bool {
  let Some(filename) = rel
    .strip_prefix("assets/")
    .and_then(|r| r.rsplit('/').next())
  else {
    return false;
  };
  let Some((stem, ext)) = filename.rsplit_once('.') else {
    return false;
  };
  let bytes = stem.as_bytes();
  if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) || bytes.len() < 10 {
    return false;
  }
  let (prefix, hash) = bytes.split_at(bytes.len() - 8);
  prefix.ends_with(b"-")
    && hash
      .iter()
      .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    && hash
      .iter()
      .any(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// Shared headers for a streamed static asset, whether the body is sent
/// (GET) or its length is announced only (HEAD).
///
/// Only Vite's content-hashed `assets/*` files receive `immutable`; unhashed
/// static files (worker scripts, vendored dictionaries, icons) use `no-cache`
/// so updates take effect on reload without stale browser caches.
pub(super) fn asset_response(
  body: Body,
  content_type: &'static str,
  content_length: u64,
  is_hashed_asset: bool,
) -> Response {
  let mut response = Response::new(body);
  response
    .headers_mut()
    .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
  response
    .headers_mut()
    .insert(header::CONTENT_LENGTH, HeaderValue::from(content_length));
  let cache_control = if is_hashed_asset {
    "public, max-age=31536000, immutable"
  } else {
    "no-cache"
  };
  response.headers_mut().insert(
    header::CACHE_CONTROL,
    HeaderValue::from_static(cache_control),
  );
  response
}

/// Async regular-file probe: `None` for a missing path, a directory or an
/// unreadable entry, so callers keep exactly the fall-through the old
/// synchronous `is_file()` gave them. Returns the metadata so a HEAD
/// request can announce the length without a second stat.
async fn regular_file_metadata(path: &Path) -> Option<std::fs::Metadata> {
  match tokio::fs::metadata(path).await {
    Ok(metadata) if metadata.is_file() => Some(metadata),
    _ => None,
  }
}

/// The static fallback handler (`serveStatic`, `static.ts:182-274`),
/// mounted as the router fallback after every API route.
pub async fn serve_static(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  let raw_pathname = req.uri().path().to_string();
  // API and health endpoints are never served as static files; in
  // the Axum router they are matched first, so reaching here means
  // notFound (Bun's `next()` falls through to the same body).
  if raw_pathname.starts_with("/api") || raw_pathname == HEALTH_PATH {
    return not_found_response();
  }
  let nonce = req.extensions().get::<PreviewNonce>().map(|n| n.0.clone());
  let is_head = req.method() == Method::HEAD;
  let root = state.frontend_root();

  let pathname = match percent_decode(&raw_pathname) {
    Ok(decoded) => decoded,
    Err(()) => {
      state.logger.warn(
        "Asset path rejected: malformed encoding",
        &[
          ("event", json!("static_asset")),
          ("pathname", json!(raw_pathname)),
        ],
      );
      return json_error(
        StatusCode::BAD_REQUEST,
        ApiErrorCode::InvalidRequest,
        "Bad request",
      );
    }
  };
  // A NUL-containing path is treated as missing, matching Bun:
  // Node's `path.join` does not throw on NUL, `existsSync` returns
  // false for it, and Bun falls through to the extension/SPA-fallback
  // logic below. (Directory difference, deliberately kept: Bun's
  // `existsSync(directory)` is true, so a directory request reaches
  // `Bun.file(...).text()`/Response construction and throws → 500;
  // Rust's metadata probe is not a file for a directory, so it falls
  // through to 404/SPA fallback instead. Rust behaviour is kept.)
  let is_worker = pathname == RENDER_COMPILER_WORKER_PATH;
  let finish = |response: Response| -> Response {
    if is_worker {
      with_document_csp(response, RENDER_COMPILER_WORKER_CSP)
    } else {
      response
    }
  };

  let rel: &str = if pathname == "/" {
    "index.html"
  } else {
    pathname.trim_start_matches('/')
  };
  let resolved = normalize_path(&root.join(rel));
  if !is_inside_root(&resolved, root) {
    state.logger.warn(
      "Asset path rejected: path traversal",
      &[
        ("event", json!("static_asset")),
        ("pathname", json!(pathname)),
      ],
    );
    return finish(json_error(
      StatusCode::FORBIDDEN,
      ApiErrorCode::Forbidden,
      "Forbidden",
    ));
  }

  // Async probe instead of the blocking `is_file()`: the metadata is
  // kept so HEAD reuses its length below (one stat per request).
  if let Some(metadata) = regular_file_metadata(&resolved).await {
    let ext = bun_extension(&resolved);
    if ext == ".html" {
      return finish(html_response(&state, &resolved, &pathname, nonce).await);
    }
    let content_type = content_type_for_ext(&ext).unwrap_or("application/octet-stream");
    // Stream the file (Bun streams `Bun.file`): the WebView loads many
    // chunks concurrently at startup, so buffering each one whole is
    // wasted peak RAM.
    let serve_failure = |err: &std::io::Error| {
      state.logger.error(
        "Unexpected static-serving failure",
        &[
          ("event", json!("static_asset")),
          ("pathname", json!(pathname)),
          ("error", json!(err.to_string())),
        ],
      );
      internal_error_response()
    };
    let is_hashed_asset = is_hashed_asset_path(rel);
    // HEAD announces the headers only: the metadata above already
    // resolved readable-ness and the length without opening the file,
    // so no handle is held and no body is ever produced. Only GET opens
    // the file for streaming.
    if is_head {
      return finish(asset_response(
        Body::empty(),
        content_type,
        metadata.len(),
        is_hashed_asset,
      ));
    }
    let file = match tokio::fs::File::open(&resolved).await {
      Ok(file) => file,
      Err(err) => return finish(serve_failure(&err)),
    };
    let metadata = match file.metadata().await {
      Ok(metadata) => metadata,
      Err(err) => return finish(serve_failure(&err)),
    };
    return finish(asset_response(
      Body::from_stream(ReaderStream::new(file)),
      content_type,
      metadata.len(),
      is_hashed_asset,
    ));
  }

  // Missing file with an extension: 404, never the SPA fallback.
  if rel.contains('.') {
    state.logger.warn(
      "Static asset not found",
      &[
        ("event", json!("static_asset")),
        ("pathname", json!(pathname)),
      ],
    );
    return finish(not_found_response());
  }

  // SPA fallback for browser navigation routes.
  state.logger.info(
    "SPA fallback to index.html",
    &[
      ("event", json!("static_fallback")),
      ("pathname", json!(pathname)),
    ],
  );
  let index_file = root.join("index.html");
  // Same async probe: only a regular index.html is served; anything
  // else keeps the existing 404.
  if matches!(
    tokio::fs::metadata(&index_file).await,
    Ok(metadata) if metadata.is_file()
  ) {
    return finish(html_response(&state, &index_file, &pathname, nonce).await);
  }
  finish(not_found_response())
}
