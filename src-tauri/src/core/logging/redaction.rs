use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// ---------------------------------------------------------------------------
// Path redaction — port of `sanitize-path.ts`
// ---------------------------------------------------------------------------

/// Prefixes replaced before a path reaches a log line.
#[derive(Debug, Clone, Default)]
pub struct PathRedactionContext {
  /// Repository root in development; replaced with `<repo>`.
  pub repo_root: Option<PathBuf>,
  /// Directory containing the executable; replaced with `<exe-dir>`.
  pub exe_dir: Option<PathBuf>,
}

fn user_profile_dir() -> PathBuf {
  // `homedir()` in Node. USERPROFILE is the Windows source; HOME elsewhere.
  std::env::var_os("USERPROFILE")
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    .unwrap_or_default()
}

fn normalize_prefix(path: &Path) -> String {
  let mut normalized = path.to_string_lossy().replace('\\', "/");
  while normalized.len() > 1 && normalized.ends_with('/') {
    normalized.pop();
  }
  normalized
}

/// Normalized environment-derived prefixes (user profile, temp dir),
/// computed once per process instead of on every logged path.
fn base_prefixes() -> &'static [(String, &'static str)] {
  static BASE: OnceLock<Vec<(String, &'static str)>> = OnceLock::new();
  BASE.get_or_init(|| {
    let mut rules = vec![
      (normalize_prefix(&user_profile_dir()), "%USERPROFILE%"),
      (normalize_prefix(&std::env::temp_dir()), "%TEMP%"),
    ];
    rules.retain(|(prefix, _)| !prefix.is_empty());
    rules.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
    rules
  })
}

/// Case-insensitive prefix strip that allocates nothing: compares the
/// prefix char by char with Unicode-aware case folding.
fn strip_prefix_ci<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
  let mut chars = path.char_indices();
  let mut end = 0;
  for wanted in prefix.chars() {
    let (index, found) = chars.next()?;
    if !found.to_lowercase().eq(wanted.to_lowercase()) {
      return None;
    }
    end = index + found.len_utf8();
  }
  Some(&path[end..])
}

/// Renders a filesystem path for a log line without leaking identifying
/// prefixes. Sensitive roots are replaced, longest match first:
///
/// - user profile → `%USERPROFILE%`
/// - temp dir → `%TEMP%`
/// - repository → `<repo>`
/// - executable dir → `<exe-dir>`
///
/// Matching is case-insensitive (Windows paths), as in `sanitize-path.ts`.
/// The environment-derived prefixes are normalized once per process and
/// matching never allocates lowercase copies.
pub fn sanitize_path_for_log(path: &str, context: &PathRedactionContext) -> String {
  if path.is_empty() {
    return path.to_string();
  }
  let normalized = path.replace('\\', "/");

  let mut owned: Vec<(String, &'static str)> = Vec::new();
  if let Some(repo) = &context.repo_root {
    owned.push((normalize_prefix(repo), "<repo>"));
  }
  if let Some(exe_dir) = &context.exe_dir {
    owned.push((normalize_prefix(exe_dir), "<exe-dir>"));
  }
  owned.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));

  let mut rules: Vec<(&str, &'static str)> = base_prefixes()
    .iter()
    .map(|(prefix, label)| (prefix.as_str(), *label))
    .collect();
  rules.extend(
    owned
      .iter()
      .map(|(prefix, label)| (prefix.as_str(), *label)),
  );
  rules.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));

  for (prefix, label) in rules {
    if prefix.is_empty() {
      continue;
    }
    if let Some(rest) = strip_prefix_ci(&normalized, prefix) {
      return format!("{label}{rest}");
    }
  }
  normalized
}

/// Convenience for the common `{event: "..."}` context shape used by the
/// database layer, keeping call sites one line long.
pub fn event_context(event: &str) -> Vec<(&str, Value)> {
  vec![("event", json!(event))]
}
