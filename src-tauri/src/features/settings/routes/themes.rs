//! Available-theme listing for the appearance routes.

use crate::core::logging::SharedLogger;
use crate::core::state::{AppState, ThemeListCache};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

/// The directory's mtime, or `None` when it cannot be read (missing
/// directory, permission failure) — a distinct state that never equals
/// a cached `Some` mtime, so a later-created directory is rescanned.
fn dir_mtime(dir: &Path) -> Option<SystemTime> {
  std::fs::metadata(dir)
    .ok()
    .and_then(|meta| meta.modified().ok())
}

/// The available themes (`listThemes`, `routes/settings.ts:152-177`):
/// the JSON files in the themes directory, display name from the
/// declared JSON `name` (ADR-054) with the filename derivation only
/// as a fallback on read error, sorted by id. Any directory failure
/// yields an empty list.
///
/// The parsed listing is cached on `AppState` by directory mtime: adding
/// or removing a theme file changes the directory mtime and forces a
/// rescan, while a content-only rewrite of one file may not, and is served
/// from cache (accepted: the theme set, names included, changes on the
/// next directory-level change or restart).
pub(super) async fn list_themes(state: &AppState, themes_dir: &Path) -> Vec<(String, String)> {
  let cache = Arc::clone(&state.theme_list_cache);
  let dir = themes_dir.to_path_buf();
  // Every filesystem call (the mtime stat, `read_dir`, each theme's
  // `read_to_string`) runs on the blocking pool; none of it may stall an
  // async worker.
  match tokio::task::spawn_blocking(move || list_themes_blocking(&cache, &dir)).await {
    Ok(themes) => themes,
    Err(error) => listing_failure(&state.logger, &error.to_string()),
  }
}

/// The blocking half of [`list_themes`]: serves the cached entry while the
/// directory mtime still matches it, otherwise rescans and replaces it.
/// The cache lock is taken only around the entry read or write, never
/// across the filesystem calls in between.
pub(super) fn list_themes_blocking(
  cache: &ThemeListCache,
  themes_dir: &Path,
) -> Vec<(String, String)> {
  let mtime = dir_mtime(themes_dir);
  if let Some(cached) = cache.get(themes_dir, mtime) {
    return cached;
  }
  let themes = scan_themes(themes_dir);
  cache.update(themes_dir, mtime, themes.clone());
  themes
}

/// Fallback for a failed blocking task: the same empty list a missing or
/// unreadable directory yields, with the failure recorded through the
/// injected logger (a `spawn_blocking` join error is a panic or a runtime
/// shutdown, never a per-theme read error the scan already tolerates).
pub(super) fn listing_failure(logger: &SharedLogger, detail: &str) -> Vec<(String, String)> {
  logger.error(
    "Theme listing failed",
    &[
      ("event", serde_json::json!("theme_listing_failed")),
      ("error", serde_json::json!(detail)),
    ],
  );
  Vec::new()
}

fn scan_themes(themes_dir: &Path) -> Vec<(String, String)> {
  let Ok(entries) = std::fs::read_dir(themes_dir) else {
    return Vec::new();
  };
  let mut themes: Vec<(String, String)> = Vec::new();
  for entry in entries.flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    let Some(id) = name.strip_suffix(".json") else {
      continue;
    };
    let id = id.to_string();
    let mut display_name = filename_display_name(&id);
    if let Ok(text) = std::fs::read_to_string(entry.path()) {
      if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
        if let Some(declared) = parsed.get("name").and_then(Value::as_str) {
          if !declared.is_empty() {
            display_name = declared.to_string();
          }
        }
      }
    }
    themes.push((id, display_name));
  }
  themes.sort_by(|a, b| a.0.cmp(&b.0));
  themes
}

/// The filename fallback (`routes/settings.ts:158-160`):
/// `id.replace(/(^|-)(\w)/g, …)` — a word character at the start or
/// after a hyphen is uppercased, the hyphen becoming a space.
pub(super) fn filename_display_name(id: &str) -> String {
  let chars: Vec<char> = id.chars().collect();
  let mut out = String::with_capacity(id.len());
  let mut i = 0;
  while i < chars.len() {
    let c = chars[i];
    if i == 0 && (c.is_ascii_alphanumeric() || c == '_') {
      out.extend(c.to_uppercase());
      i += 1;
    } else if c == '-'
      && i + 1 < chars.len()
      && (chars[i + 1].is_ascii_alphanumeric() || chars[i + 1] == '_')
    {
      out.push(' ');
      out.extend(chars[i + 1].to_uppercase());
      i += 2;
    } else {
      out.push(c);
      i += 1;
    }
  }
  out
}
