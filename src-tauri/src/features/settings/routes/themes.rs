//! Available-theme listing for the appearance routes.

use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// One cached listing: the directory mtime it was built from and the
/// parsed `(id, display name)` pairs.
struct ThemeCacheEntry {
  mtime: Option<SystemTime>,
  themes: Vec<(String, String)>,
}

/// Listings keyed by themes directory. The appearance GET and the
/// validate-on-PUT both list themes, so without this every call re-read
/// and re-parsed every theme JSON. One entry per directory ever seen;
/// the application has exactly one themes directory.
static THEME_CACHE: Mutex<Option<HashMap<PathBuf, ThemeCacheEntry>>> = Mutex::new(None);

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
/// The parsed listing is cached by directory mtime: adding or removing a
/// theme file changes the directory mtime and forces a rescan, while a
/// content-only rewrite of one file may not, and is served from cache
/// (accepted: the theme set, names included, changes on the next
/// directory-level change or restart).
pub(super) fn list_themes(themes_dir: &Path) -> Vec<(String, String)> {
  let mtime = dir_mtime(themes_dir);
  let Ok(mut cache) = THEME_CACHE.lock() else {
    return scan_themes(themes_dir);
  };
  let entries = cache.get_or_insert_with(HashMap::new);
  if let Some(entry) = entries.get(themes_dir) {
    if entry.mtime == mtime {
      return entry.themes.clone();
    }
  }
  let themes = scan_themes(themes_dir);
  entries.insert(
    themes_dir.to_path_buf(),
    ThemeCacheEntry {
      mtime,
      themes: themes.clone(),
    },
  );
  themes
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
