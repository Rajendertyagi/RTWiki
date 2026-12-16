//! Static SPA serving (Phase 4 task 6) — port of
//! `src/server/static.ts` plus the pre-paint theme bootstrap from
//! `src/server/theme/bootstrap.ts` (with `web/theme/{css-variables,
//! tokens,theme-definition}.ts` and the `LAYOUT`/`MOTION`/`Z_INDEX`
//! values from `web/config/index.ts` it depends on).
//!
//! Behaviour, exactly as Bun:
//! - `/api*` and `/health` pass through (here: the router `notFound`
//!   body, since those routes are matched before this fallback);
//! - malformed percent-encoding → `400 {"error":"Bad request"}`;
//! - path traversal outside the frontend root →
//!   `403 {"error":"Forbidden"}` (no `code`, unlike the Host guard);
//! - existing files served byte-exact with the Bun content-type map
//!   and `public, max-age=31536000, immutable` caching;
//! - `.html` files (and the SPA fallback document) get the
//!   per-request preview nonce injected as
//!   `<meta name="rtwiki-preview-nonce">` before `</head>`, then the
//!   nonced pre-paint theme `<script>` + inline `<style>` before
//!   `</head>`, with `Cache-Control: no-store` so a cached body can
//!   never be paired with another response's nonce;
//! - a missing path with a file extension → `404 {"error":"Not found"}`;
//! - a missing extensionless path falls back to `index.html`, or
//!   `notFound` when there is no index (missing dist dir);
//! - `/render-compiler-worker.js` carries the narrow
//!   `wasm-unsafe-eval` CSP on every outcome (`app.ts:382-385`).

use crate::core::config::{HEALTH_PATH, RENDER_COMPILER_WORKER_PATH};
use crate::core::error::{internal_error_response, json_error, not_found_response};
use crate::core::state::AppState;
use crate::features::settings::repo::is_valid_theme_id;
use crate::http::middleware::headers::{with_document_csp, PreviewNonce, RENDER_COMPILER_WORKER_CSP};
use axum::{
  body::Body,
  extract::{Request, State},
  http::{header, HeaderValue, StatusCode},
  response::Response,
};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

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
fn inject_nonce_meta(html: &str, nonce: &str) -> Option<String> {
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
fn percent_decode(input: &str) -> Result<String, ()> {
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

/// Lexical normalisation (`.`/`..` resolved without touching the
/// filesystem), standing in for Node `path.join` normalisation.
fn normalize_path(path: &Path) -> PathBuf {
  let mut out = PathBuf::new();
  for component in path.components() {
    match component {
      Component::RootDir => out.push(Path::new("/")),
      Component::Prefix(prefix) => out.push(prefix.as_os_str()),
      Component::CurDir => {}
      Component::ParentDir => {
        if !out.pop() {
          out.push("..");
        }
      }
      Component::Normal(part) => out.push(part),
    }
  }
  out
}

/// Bun's `isInsideRoot` (`static.ts:161-169`): the relative path from
/// root must be non-empty and must not start with `..` — including a
/// literal `..foo` first segment, which Bun also rejects.
fn is_inside_root(resolved: &Path, root: &Path) -> bool {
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
    None => text.chars().last().map(|c| c.to_string()).unwrap_or_default(),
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

  // Pre-paint theme bootstrap (static.ts:116-134).
  let appearance = state
    .read_appearance_settings()
    .await
    .unwrap_or_default();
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
  ) {
    Ok(bootstrap) => {
      let nonce_attr = match &nonce {
        Some(nonce) => format!(" nonce=\"{}\"", escape_html_attribute(nonce)),
        None => String::new(),
      };
      let tags = format!(
        "<script{nonce_attr}>{}</script><style>{}</style>",
        bootstrap.script, bootstrap.style
      );
      if let Some(pos) = html.find("</head>") {
        let mut out = String::with_capacity(html.len() + tags.len());
        out.push_str(&html[..pos]);
        out.push_str(&tags);
        out.push_str(&html[pos..]);
        html = out;
      }
    }
    Err(error) => {
      state.logger.error(
        "Theme bootstrap failed; serving unmodified document",
        &[
          ("event", json!("theme_bootstrap_failed")),
          ("error", json!(error)),
        ],
      );
    }
  }

  let mut response = Response::new(Body::from(html));
  response.headers_mut().insert(
    header::CONTENT_TYPE,
    HeaderValue::from_static("text/html; charset=utf-8"),
  );
  response.headers_mut().insert(
    header::CACHE_CONTROL,
    HeaderValue::from_static("no-store"),
  );
  response
}

/// The static fallback handler (`serveStatic`, `static.ts:182-274`),
/// mounted as the router fallback after every API route.
pub async fn serve_static(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let raw_pathname = req.uri().path().to_string();
  // API and health endpoints are never served as static files; in
  // the Axum router they are matched first, so reaching here means
  // notFound (Bun's `next()` falls through to the same body).
  if raw_pathname.starts_with("/api") || raw_pathname == HEALTH_PATH {
    return not_found_response();
  }
  let nonce = req
    .extensions()
    .get::<PreviewNonce>()
    .map(|n| n.0.clone());
  let root = normalize_path(&state.frontend_dist_dir);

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
      return json_error(StatusCode::BAD_REQUEST, "Bad request");
    }
  };
  // A NUL-containing path is treated as missing, matching Bun:
  // Node's `path.join` does not throw on NUL, `existsSync` returns
  // false for it, and Bun falls through to the extension/SPA-fallback
  // logic below. (Directory difference, deliberately kept: Bun's
  // `existsSync(directory)` is true, so a directory request reaches
  // `Bun.file(...).text()`/Response construction and throws → 500;
  // Rust's `is_file()` is false for a directory, so it falls through
  // to 404/SPA fallback instead. Rust behaviour is kept.)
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
  if !is_inside_root(&resolved, &root) {
    state.logger.warn(
      "Asset path rejected: path traversal",
      &[
        ("event", json!("static_asset")),
        ("pathname", json!(pathname)),
      ],
    );
    return finish(json_error(StatusCode::FORBIDDEN, "Forbidden"));
  }

  if resolved.is_file() {
    let ext = bun_extension(&resolved);
    if ext == ".html" {
      return finish(html_response(&state, &resolved, &pathname, nonce).await);
    }
    let content_type = content_type_for_ext(&ext).unwrap_or("application/octet-stream");
    return match tokio::fs::read(&resolved).await {
      Ok(bytes) => {
        let mut response = Response::new(Body::from(bytes));
        if let Ok(value) = HeaderValue::from_str(content_type) {
          response.headers_mut().insert(header::CONTENT_TYPE, value);
        }
        response.headers_mut().insert(
          header::CACHE_CONTROL,
          HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
        finish(response)
      }
      Err(err) => {
        state.logger.error(
          "Unexpected static-serving failure",
          &[
            ("event", json!("static_asset")),
            ("pathname", json!(pathname)),
            ("error", json!(err.to_string())),
          ],
        );
        finish(internal_error_response())
      }
    };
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
  if index_file.is_file() {
    return finish(html_response(&state, &index_file, &pathname, nonce).await);
  }
  finish(not_found_response())
}

// ---------------------------------------------------------------------------
// Pre-paint theme bootstrap (src/server/theme/bootstrap.ts)
// ---------------------------------------------------------------------------

/// The built bootstrap (`ThemeBootstrap`, `bootstrap.ts:27-36`).
struct ThemeBootstrap {
  script: String,
  style: String,
}

/// A validated compact theme definition (`ParsedThemeDefinition`,
/// `theme-definition.ts:61-69`).
struct ThemeDefinition {
  primary_color: String,
  primary_shade: Option<PrimaryShade>,
  accent: Option<Accent>,
  colors: Option<Vec<(String, Vec<String>)>>,
  canvas: Option<Canvas>,
}

#[derive(Clone, Copy)]
enum PrimaryShade {
  One(u32),
  PerScheme { light: u32, dark: u32 },
}

struct Accent {
  light: String,
  dark: String,
}

struct Canvas {
  light: Option<String>,
  dark: Option<String>,
}

fn is_hex_color(value: &str) -> bool {
  value.len() == 7
    && value.starts_with('#')
    && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn shade_index(value: &Value) -> Option<u32> {
  let n = value.as_u64()?;
  // Zod `z.number().int().min(0).max(9)`: reject non-integers (as_u64
  // already excludes negatives/floats with fractions via as_f64 check).
  if value.as_f64().is_some_and(|f| f.fract() != 0.0) {
    return None;
  }
  if n <= 9 {
    Some(n as u32)
  } else {
    None
  }
}

fn reject_unknown_keys(obj: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
  for key in obj.keys() {
    if !allowed.contains(&key.as_str()) {
      return Err(format!("Unrecognized key: \"{key}\""));
    }
  }
  Ok(())
}

fn required_string(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
  obj
    .get(key)
    .and_then(Value::as_str)
    .map(str::to_string)
    .ok_or_else(|| format!("{key} must be a string"))
}

/// `parseThemeDefinition` (`theme-definition.ts:72-87`): the strict
/// `schemaVersion: 1` loader. Any failure is an `Err` (Bun throws).
fn parse_theme_definition(input: &Value) -> Result<ThemeDefinition, String> {
  let obj = input
    .as_object()
    .ok_or_else(|| "theme definition must be an object".to_string())?;
  reject_unknown_keys(
    obj,
    &[
      "schemaVersion",
      "id",
      "name",
      "primaryColor",
      "primaryShade",
      "accent",
      "colors",
      "canvas",
    ],
  )?;
  let version_ok = obj
    .get("schemaVersion")
    .and_then(Value::as_f64)
    .is_some_and(|v| v == 1.0);
  if !version_ok {
    return Err("schemaVersion must be 1".to_string());
  }
  let id = required_string(obj, "id")?;
  if !is_valid_theme_id(&id) {
    return Err("id must match the theme id pattern".to_string());
  }
  if required_string(obj, "name")?.is_empty() {
    return Err("name must not be empty".to_string());
  }
  let primary_color = required_string(obj, "primaryColor")?;
  if primary_color.is_empty() {
    return Err("primaryColor must not be empty".to_string());
  }
  let primary_shade = match obj.get("primaryShade") {
    None => None,
    Some(value) => {
      if let Some(one) = shade_index(value) {
        Some(PrimaryShade::One(one))
      } else {
        let shade_obj = value
          .as_object()
          .ok_or_else(|| "primaryShade must be a number or object".to_string())?;
        reject_unknown_keys(shade_obj, &["light", "dark"])?;
        let light = shade_obj
          .get("light")
          .and_then(shade_index)
          .ok_or_else(|| "primaryShade.light must be an integer 0-9".to_string())?;
        let dark = shade_obj
          .get("dark")
          .and_then(shade_index)
          .ok_or_else(|| "primaryShade.dark must be an integer 0-9".to_string())?;
        Some(PrimaryShade::PerScheme { light, dark })
      }
    }
  };
  let accent = match obj.get("accent") {
    None => None,
    Some(value) => {
      let accent_obj = value
        .as_object()
        .ok_or_else(|| "accent must be an object".to_string())?;
      reject_unknown_keys(accent_obj, &["light", "dark"])?;
      let light = required_string(accent_obj, "light")?;
      let dark = required_string(accent_obj, "dark")?;
      if light.is_empty() || dark.is_empty() {
        return Err("accent values must not be empty".to_string());
      }
      Some(Accent { light, dark })
    }
  };
  let colors = match obj.get("colors") {
    None => None,
    Some(value) => {
      let colors_obj = value
        .as_object()
        .ok_or_else(|| "colors must be an object".to_string())?;
      let mut out = Vec::with_capacity(colors_obj.len());
      for (name, tuple) in colors_obj {
        let items = tuple
          .as_array()
          .ok_or_else(|| format!("colors.{name} must be an array"))?;
        if items.len() != 10 {
          return Err(format!("colors.{name} must have exactly 10 shades"));
        }
        let mut shades = Vec::with_capacity(10);
        for item in items {
          let hex = item
            .as_str()
            .ok_or_else(|| format!("colors.{name} entries must be strings"))?;
          if !is_hex_color(hex) {
            return Err(format!("colors.{name} entries must be #rrggbb"));
          }
          shades.push(hex.to_string());
        }
        out.push((name.clone(), shades));
      }
      Some(out)
    }
  };
  let canvas = match obj.get("canvas") {
    None => None,
    Some(value) => {
      let canvas_obj = value
        .as_object()
        .ok_or_else(|| "canvas must be an object".to_string())?;
      reject_unknown_keys(canvas_obj, &["light", "dark"])?;
      let light = match canvas_obj.get("light") {
        None => None,
        Some(v) => {
          let hex = v.as_str().ok_or_else(|| "canvas.light must be a string".to_string())?;
          if !is_hex_color(hex) {
            return Err("canvas.light must be #rrggbb".to_string());
          }
          Some(hex.to_string())
        }
      };
      let dark = match canvas_obj.get("dark") {
        None => None,
        Some(v) => {
          let hex = v.as_str().ok_or_else(|| "canvas.dark must be a string".to_string())?;
          if !is_hex_color(hex) {
            return Err("canvas.dark must be #rrggbb".to_string());
          }
          Some(hex.to_string())
        }
      };
      Some(Canvas { light, dark })
    }
  };
  Ok(ThemeDefinition {
    primary_color,
    primary_shade,
    accent,
    colors,
    canvas,
  })
}

fn color_tuple<'a>(colors: &'a Option<Vec<(String, Vec<String>)>>, name: &str) -> Option<&'a [String]> {
  colors
    .as_ref()
    .and_then(|list| list.iter().find(|(n, _)| n == name))
    .map(|(_, tuple)| tuple.as_slice())
}

/// Mantine DEFAULT_THEME tuples, copied verbatim (`tokens.ts:17-122`).
const BUILTIN_GRAY: [&str; 10] = [
  "#f8f9fa", "#f1f3f5", "#e9ecef", "#dee2e6", "#ced4da", "#adb5bd", "#868e96", "#495057",
  "#343a40", "#212529",
];
const BUILTIN_DARK: [&str; 10] = [
  "#C9C9C9", "#b8b8b8", "#828282", "#696969", "#424242", "#3b3b3b", "#2e2e2e", "#242424",
  "#1f1f1f", "#141414",
];
const BUILTIN_INDIGO: [&str; 10] = [
  "#edf2ff", "#dbe4ff", "#bac8ff", "#91a7ff", "#748ffc", "#5c7cfa", "#4c6ef5", "#4263eb",
  "#3b5bdb", "#364fc7",
];
const BUILTIN_BLUE: [&str; 10] = [
  "#e7f5ff", "#d0ebff", "#a5d8ff", "#74c0fc", "#4dabf7", "#339af0", "#228be6", "#1c7ed6",
  "#1971c2", "#1864ab",
];
/// `BUILTIN_CYAN_TUPLE` (`src/web/theme/tokens.ts:59-70`), verbatim.
const BUILTIN_CYAN: [&str; 10] = [
  "#e3fafc", "#c5f6fa", "#99e9f2", "#66d9e8", "#3bc9db", "#22b8cf", "#15aabf", "#1098ad",
  "#0c8599", "#0b7285",
];
/// `BUILTIN_TEAL_TUPLE` (`src/web/theme/tokens.ts:87-98`), verbatim.
const BUILTIN_TEAL: [&str; 10] = [
  "#e6fcf5", "#c3fae8", "#96f2d7", "#63e6be", "#38d9a9", "#20c997", "#12b886", "#0ca678",
  "#099268", "#087f5b",
];
const BUILTIN_VIOLET: [&str; 10] = [
  "#f3f0ff", "#e5dbff", "#d0bfff", "#b197fc", "#9775fa", "#845ef7", "#7950f2", "#7048e8",
  "#6741d9", "#5f3dc4",
];

fn builtin_tuple(name: &str) -> Option<&'static [&'static str]> {
  Some(match name {
    "gray" => &BUILTIN_GRAY,
    "dark" => &BUILTIN_DARK,
    "indigo" => &BUILTIN_INDIGO,
    "cyan" => &BUILTIN_CYAN,
    "blue" => &BUILTIN_BLUE,
    "teal" => &BUILTIN_TEAL,
    "violet" => &BUILTIN_VIOLET,
    _ => return None,
  })
}

fn tuple_at(tuple: &[String], index: usize) -> String {
  tuple
    .get(index)
    .or_else(|| tuple.last())
    .cloned()
    .unwrap_or_else(|| "#ffffff".to_string())
}

fn tuple_at_static(tuple: &[&str], index: usize) -> String {
  tuple
    .get(index)
    .or_else(|| tuple.last())
    .map(|s| s.to_string())
    .unwrap_or_else(|| "#ffffff".to_string())
}

/// One scheme's resolved surfaces (`ResolvedSurfaceSet`, `tokens.ts:125-136`).
struct SurfaceSet {
  canvas: String,
  chrome: String,
  rail: String,
  floating: String,
  border: String,
  text: String,
  text_muted: String,
  default_surface: String,
  disabled: String,
  disabled_border: String,
}

/// `resolveThemeSurfaces` for a parsed definition (`tokens.ts:174-217`):
/// gray/dark come from `colors` or the built-ins; the classic-indigo
/// derivation override is keyed by the (overridden) theme id.
fn resolve_theme_surfaces(def: &ThemeDefinition, theme_id: &str) -> (SurfaceSet, SurfaceSet) {
  resolve_with_tuples(def, theme_id)
}

fn resolve_with_tuples(def: &ThemeDefinition, theme_id: &str) -> (SurfaceSet, SurfaceSet) {
  let gray_custom = color_tuple(&def.colors, "gray");
  let dark_custom = color_tuple(&def.colors, "dark");
  let gray_at = |index: usize| -> String {
    match gray_custom {
      Some(tuple) => tuple_at(tuple, index),
      None => tuple_at_static(&BUILTIN_GRAY, index),
    }
  };
  let dark_at = |index: usize| -> String {
    match dark_custom {
      Some(tuple) => tuple_at(tuple, index),
      None => tuple_at_static(&BUILTIN_DARK, index),
    }
  };
  let canvas_light = def
    .canvas
    .as_ref()
    .and_then(|c| c.light.clone())
    .unwrap_or_else(|| "#ffffff".to_string());
  let canvas_dark = def
    .canvas
    .as_ref()
    .and_then(|c| c.dark.clone())
    .unwrap_or_else(|| dark_at(7));
  let mut light = SurfaceSet {
    canvas: canvas_light,
    chrome: gray_at(1),
    rail: gray_at(2),
    floating: "#ffffff".to_string(),
    border: gray_at(3),
    text: gray_at(9),
    text_muted: gray_at(6),
    default_surface: gray_at(0),
    disabled: gray_at(2),
    disabled_border: gray_at(2),
  };
  let mut dark = SurfaceSet {
    canvas: canvas_dark,
    chrome: dark_at(8),
    rail: dark_at(9),
    floating: dark_at(6),
    border: dark_at(4),
    text: dark_at(0),
    text_muted: dark_at(2),
    default_surface: dark_at(6),
    disabled: dark_at(5),
    disabled_border: dark_at(6),
  };
  if theme_id == "classic-indigo" {
    light.text_muted = gray_at(7);
    dark.text_muted = dark_at(1);
  }
  (light, dark)
}

/// `resolvePrimaryFilledHex` (`tokens.ts:238-250`).
fn resolve_primary_filled_hex(def: &ThemeDefinition, scheme: &str) -> String {
  let shade = match def.primary_shade {
    Some(PrimaryShade::One(n)) => n as usize,
    Some(PrimaryShade::PerScheme { light, dark }) => {
      if scheme == "light" {
        light as usize
      } else {
        dark as usize
      }
    }
    None => {
      if scheme == "light" {
        6
      } else {
        8
      }
    }
  };
  let accent_name = def.accent.as_ref().map(|accent| {
    if scheme == "light" {
      accent.light.clone()
    } else {
      accent.dark.clone()
    }
  });
  // Accent tuple (custom wins over built-in), else primary tuple,
  // else the blue built-in — Bun's `??` chain.
  if let Some(name) = &accent_name {
    if let Some(tuple) = color_tuple(&def.colors, name) {
      return tuple_at(tuple, shade);
    }
    if let Some(tuple) = builtin_tuple(name) {
      return tuple_at_static(tuple, shade);
    }
  }
  if let Some(tuple) = color_tuple(&def.colors, &def.primary_color) {
    return tuple_at(tuple, shade);
  }
  if let Some(tuple) = builtin_tuple(&def.primary_color) {
    return tuple_at_static(tuple, shade);
  }
  tuple_at_static(&BUILTIN_BLUE, shade)
}

/// One scheme's CSS variables (`schemeVariables`, `css-variables.ts:27-66`).
fn scheme_variables(
  def: &ThemeDefinition,
  theme_id: &str,
  scheme: &str,
) -> Vec<(String, String)> {
  let (light, dark) = resolve_theme_surfaces(def, theme_id);
  let surfaces = if scheme == "light" { &light } else { &dark };
  let filled = resolve_primary_filled_hex(def, scheme);
  let hover = if scheme == "light" {
    "color-mix(in srgb, var(--mantine-color-text) 4%, transparent)"
  } else {
    "color-mix(in srgb, var(--mantine-color-text) 6%, transparent)"
  };
  let selected_pct = if scheme == "light" { "12%" } else { "18%" };
  let selected = format!(
    "color-mix(in srgb, var(--mantine-primary-color-filled) {selected_pct}, transparent)"
  );
  let pairs: [(&str, String); 17] = [
    ("--mantine-color-body", surfaces.canvas.clone()),
    ("--rtwiki-surface-chrome", surfaces.chrome.clone()),
    ("--rtwiki-surface-rail", surfaces.rail.clone()),
    ("--rtwiki-surface-floating", surfaces.floating.clone()),
    ("--mantine-color-default-border", surfaces.border.clone()),
    ("--mantine-color-text", surfaces.text.clone()),
    ("--mantine-color-default-color", surfaces.text.clone()),
    ("--mantine-color-bright", surfaces.text.clone()),
    ("--mantine-color-dimmed", surfaces.text_muted.clone()),
    ("--mantine-color-placeholder", surfaces.text_muted.clone()),
    ("--mantine-color-disabled-color", surfaces.text_muted.clone()),
    ("--mantine-color-default-hover", hover.to_string()),
    ("--rtwiki-surface-selected", selected),
    ("--mantine-color-default", surfaces.default_surface.clone()),
    ("--mantine-color-disabled", surfaces.disabled.clone()),
    ("--mantine-color-disabled-border", surfaces.disabled_border.clone()),
    ("--mantine-primary-color-filled", filled.clone()),
  ];
  let mut out: Vec<(String, String)> = pairs
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
  out.push((
    "--mantine-color-anchor".to_string(),
    filled,
  ));
  out
}

/// The shared (scheme-independent) variables
/// (`buildPrePaintSurfaceVariables`, `css-variables.ts:75-152`).
/// Values are the `LAYOUT`/`MOTION`/`Z_INDEX` constants from
/// `web/config/index.ts`, defined once here for the bootstrap.
fn shared_variables() -> Vec<(String, String)> {
  let px = |n: i64| format!("{n}px");
  let pairs: Vec<(&str, String)> = vec![
    ("--rtwiki-overlay-z-index", "1000".to_string()),
    ("--rtwiki-update-banner-z-index", "200".to_string()),
    ("--rtwiki-rail-width", px(48)),
    ("--rtwiki-divider-hit-width", px(6)),
    ("--rtwiki-divider-step-width", px(20)),
    ("--rtwiki-mobile-drawer-width", px(280)),
    ("--rtwiki-status-bar-height", px(28)),
    ("--rtwiki-chrome-band-height", px(40)),
    ("--rtwiki-scrollbar-size", px(6)),
    ("--rtwiki-row-height", px(40)),
    ("--rtwiki-panel-max-height", px(320)),
    ("--rtwiki-panel-max-width", px(360)),
    ("--rtwiki-workspace-min-width", px(480)),
    ("--rtwiki-settings-nav-width", px(200)),
    ("--rtwiki-block-controls-min-height", px(140)),
    ("--rtwiki-visual-page-block-min-height", px(169)),
    ("--rtwiki-tree-row-height", px(32)),
    ("--rtwiki-tree-row-height-dense", px(26)),
    ("--rtwiki-tree-row-inner-height", px(30)),
    ("--rtwiki-tree-row-inner-height-dense", px(24)),
    ("--rtwiki-tree-subfile-row-height", px(28)),
    ("--rtwiki-tree-subfile-row-height-dense", px(22)),
    ("--rtwiki-tree-icon-outer-height", px(22)),
    ("--rtwiki-focus-ring-width", px(2)),
    ("--rtwiki-focus-ring-offset", px(-2)),
    ("--rtwiki-rail-padding-inline", px(7)),
    ("--rtwiki-status-dot-size", px(8)),
    ("--rtwiki-tab-gap", px(2)),
    ("--rtwiki-tab-drag-spacer-width", px(40)),
    ("--rtwiki-tab-max-width", px(220)),
    ("--rtwiki-tab-min-width", px(120)),
    ("--rtwiki-tab-active-inset", px(4)),
    ("--rtwiki-tab-pad-inline-start", px(12)),
    ("--rtwiki-tab-pad-inline-end", px(4)),
    ("--rtwiki-tab-separator-inset", px(8)),
    ("--rtwiki-tab-close-size", px(24)),
    ("--rtwiki-status-bar-pad-inline", "0.25em".to_string()),
    ("--rtwiki-status-bar-font-size", "0.85em".to_string()),
    ("--rtwiki-status-bar-actions-pad", "0.1em".to_string()),
    ("--rtwiki-status-bar-actions-gap", "0.1em".to_string()),
    ("--rtwiki-status-bar-breadcrumb-gap", px(2)),
    ("--rtwiki-status-bar-crumb-pad-block", px(1)),
    ("--rtwiki-status-bar-crumb-pad-inline", px(4)),
    ("--rtwiki-status-bar-action-gap", px(3)),
    ("--rtwiki-status-bar-action-height", px(22)),
    ("--rtwiki-status-bar-action-pad-inline", "0.4em".to_string()),
    ("--rtwiki-status-bar-action-text-font-size", "0.95em".to_string()),
    ("--rtwiki-status-bar-backlinks-min-width", px(240)),
    ("--rtwiki-status-bar-backlinks-max-width", px(360)),
    ("--rtwiki-status-bar-dropdown-header-margin-bottom", px(4)),
    ("--rtwiki-status-bar-backlink-item-pad-block", px(4)),
    ("--rtwiki-status-bar-backlink-item-pad-inline", px(6)),
    // `statusBarInfoMinWidth: 260` (`src/web/config/index.ts:162`).
    ("--rtwiki-status-bar-info-min-width", px(260)),
    ("--rtwiki-motion-fast", "120ms".to_string()),
    ("--rtwiki-motion-tab", "150ms".to_string()),
    ("--rtwiki-motion-tree-hover", "150ms".to_string()),
    ("--rtwiki-motion-card-hover", "150ms".to_string()),
    ("--rtwiki-z-tab-handle", "1".to_string()),
    ("--rtwiki-z-tab-close", "2".to_string()),
    ("--rtwiki-z-tab-active", "3".to_string()),
    ("--rtwiki-z-tab-drag", "100".to_string()),
    ("--rtwiki-z-selection-bar", "2".to_string()),
  ];
  // Bun's object literal repeats a few keys (status-bar crumb/action
  // pads); JS keeps the first position with the last value — the
  // values are identical, so de-duplicate keeping first position.
  let mut out: Vec<(String, String)> = Vec::with_capacity(pairs.len());
  for (name, value) in pairs {
    if !out.iter().any(|(existing, _)| existing == name) {
      out.push((name.to_string(), value));
    }
  }
  out
}

/// `cssBlock` (`bootstrap.ts:44-51`): rejects unsafe names/values.
fn css_block(selector: &str, variables: &[(String, String)]) -> Option<String> {
  let mut declarations: Vec<String> = Vec::with_capacity(variables.len());
  for (name, value) in variables {
    let name_ok = name.starts_with("--")
      && name[2..]
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
      && name.len() > 2;
    let value_unsafe = value
      .chars()
      .any(|c| matches!(c, '<' | '>' | '{' | '}' | ';' | '`' | '\'' | '"' | '\\'));
    if !name_ok || value_unsafe {
      return None;
    }
    declarations.push(format!("{name}:{value}"));
  }
  Some(format!("{selector}{{{}}}", declarations.join(";")))
}

fn script_string(value: &str) -> String {
  serde_json::to_string(value)
    .unwrap_or_else(|_| "\"\"".to_string())
    .replace('<', "\\u003c")
}

fn read_theme(themes_dir: &Path, id: &str) -> Option<Value> {
  if !is_valid_theme_id(id) {
    return None;
  }
  let text = std::fs::read_to_string(themes_dir.join(format!("{id}.json"))).ok()?;
  serde_json::from_str(&text).ok()
}

/// `buildThemeBootstrap` (`bootstrap.ts:63-127`), with `warn`
/// receiving `(message, error)` exactly as Bun's callback does.
fn build_theme_bootstrap(
  themes_dir: &Path,
  theme_id: &str,
  color_scheme: &str,
  warn: &dyn Fn(&str, &str),
) -> Result<ThemeBootstrap, String> {
  let mut theme_id = theme_id.to_string();
  let mut json = read_theme(themes_dir, &theme_id);
  if json.is_none() {
    warn(
      &format!("[RTWiki] Theme \"{theme_id}\" is missing or invalid; using default"),
      "",
    );
    theme_id = "default".to_string();
    json = read_theme(themes_dir, &theme_id);
  }
  let Some(json) = json else {
    return Err("[RTWiki] Default theme is missing or invalid".to_string());
  };
  let parsed = match parse_theme_definition(&json) {
    Ok(parsed) => parsed,
    Err(error) => {
      warn(
        &format!("[RTWiki] Theme \"{theme_id}\" failed validation; using default"),
        &error,
      );
      theme_id = "default".to_string();
      let fallback = read_theme(themes_dir, &theme_id)
        .ok_or_else(|| "[RTWiki] Default theme is missing or invalid".to_string())?;
      parse_theme_definition(&fallback)?
    }
  };
  let shared = css_block(":root,:host", &shared_variables());
  let light = css_block(
    ":root[data-mantine-color-scheme=\"light\"],:host([data-mantine-color-scheme=\"light\"])",
    &scheme_variables(&parsed, &theme_id, "light"),
  );
  let dark = css_block(
    ":root[data-mantine-color-scheme=\"dark\"],:host([data-mantine-color-scheme=\"dark\"])",
    &scheme_variables(&parsed, &theme_id, "dark"),
  );
  let (Some(shared), Some(light), Some(dark)) = (shared, light, dark) else {
    if theme_id == "default" {
      return Err("[RTWiki] Default theme contains an unsafe CSS value".to_string());
    }
    warn(
      &format!("[RTWiki] Theme \"{theme_id}\" contains an unsafe CSS value; using default"),
      "",
    );
    return build_theme_bootstrap(themes_dir, "default", color_scheme, warn);
  };
  let scheme = script_string(color_scheme);
  let script = format!(
    "(function(){{var s={scheme};if(s==='auto'){{s=window.matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light';}}document.documentElement.dataset.mantineColorScheme=s;document.documentElement.dataset.rtwikiColorSchemeChoice={scheme};document.documentElement.dataset.rtwikiTheme={};}})()",
    script_string(&theme_id)
  );
  Ok(ThemeBootstrap {
    script,
    style: format!("{shared}{light}{dark}"),
  })
}

#[cfg(test)]
mod tests {
  use super::*;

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
    assert!(is_inside_root(&normalize_path(Path::new("/web/index.html")), &root));
    assert!(!is_inside_root(&normalize_path(Path::new("/web/../secret")), &root));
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

  #[test]
  fn bootstrap_theme_values_match_web_sources() {
    // Theme JSON copied verbatim from `src/web/themes/{classic-indigo,
    // warm-stone}.json`; expected fills derive from
    // `src/web/theme/tokens.ts` (cyan[6] for classic-indigo dark,
    // teal[5] for warm-stone dark) and the 260px min-width from
    // `src/web/config/index.ts:162`.
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-bootstrap-test-{}-{}",
      std::process::id(),
      "theme-values"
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
      .expect("classic-indigo bootstrap");
    // Dark accent is cyan at shade 6: tokens.ts BUILTIN_CYAN_TUPLE[6].
    assert!(
      classic.style.contains("--mantine-primary-color-filled:#15aabf"),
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
      .expect("warm-stone bootstrap");
    // Dark primary is teal at shade 5: tokens.ts BUILTIN_TEAL_TUPLE[5].
    assert!(
      warm.style.contains("--mantine-primary-color-filled:#20c997"),
      "warm-stone dark primary fill must be teal[5] #20c997: {}",
      warm.style
    );

    let _ = std::fs::remove_dir_all(&dir);
  }
}



