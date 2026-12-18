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
  let rest = &path[end..];
  // Only a whole path component may be replaced: the prefix `C:/Users/Raj`
  // must not rewrite the unrelated sibling `C:/Users/Rajendra/wiki.db`.
  if rest.is_empty() || rest.starts_with('/') {
    Some(rest)
  } else {
    None
  }
}

/// Matches `prefix` at the start of `text`, case-insensitively, treating `/`
/// and `\` as equivalent separators. Returns the byte length consumed.
fn match_prefix_at(text: &str, prefix: &str) -> Option<usize> {
  let mut text_chars = text.char_indices();
  let mut consumed = 0;
  for wanted in prefix.chars() {
    let (index, found) = text_chars.next()?;
    let matches = if wanted == '/' {
      found == '/' || found == '\\'
    } else {
      found.to_lowercase().eq(wanted.to_lowercase())
    };
    if !matches {
      return None;
    }
    consumed = index + found.len_utf8();
  }
  Some(consumed)
}

/// True when `rest` starts a new path component or ends the path: the prefix
/// `C:/Users/Raj` must not match inside `C:/Users/Rajendra`.
fn has_directory_boundary(rest: &str) -> bool {
  let mut chars = rest.chars();
  match chars.next() {
    None => true,
    // A dot continues a name (`Raj.old`) but also ends a sentence
    // (`Raj.` at end of string or before whitespace).
    Some('.') => match chars.next() {
      None => true,
      Some(next) => next.is_whitespace(),
    },
    Some(next) => !(next.is_alphanumeric() || matches!(next, '_' | '-')),
  }
}

/// Redacts sensitive path prefixes wherever they appear inside a whole log
/// message (not just at its start), for both separator forms, longest prefix
/// first, with directory boundaries so a prefix never corrupts a sibling
/// directory (`C:/Users/Raj` vs `C:/Users/Rajendra`).
pub fn redact_paths_in_text(text: &str, context: &PathRedactionContext) -> String {
  if text.is_empty() {
    return String::new();
  }
  let mut owned: Vec<(String, &'static str)> = Vec::new();
  if let Some(repo) = &context.repo_root {
    owned.push((normalize_prefix(repo), "<repo>"));
  }
  if let Some(exe_dir) = &context.exe_dir {
    owned.push((normalize_prefix(exe_dir), "<exe-dir>"));
  }
  let mut rules: Vec<(&str, &'static str)> = base_prefixes()
    .iter()
    .map(|(prefix, label)| (prefix.as_str(), *label))
    .collect();
  rules.extend(
    owned
      .iter()
      .map(|(prefix, label)| (prefix.as_str(), *label)),
  );
  rules.retain(|(prefix, _)| !prefix.is_empty());
  rules.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));

  let mut out = String::with_capacity(text.len());
  let mut index = 0;
  while index < text.len() {
    let rest = &text[index..];
    let mut matched: Option<(usize, &'static str)> = None;
    for (prefix, label) in &rules {
      if let Some(len) = match_prefix_at(rest, prefix) {
        if has_directory_boundary(&rest[len..]) {
          matched = Some((len, *label));
          break;
        }
      }
    }
    match matched {
      Some((len, label)) => {
        out.push_str(label);
        index += len;
      }
      None => {
        let next = rest.chars().next().expect("non-empty remainder");
        out.push(next);
        index += next.len_utf8();
      }
    }
  }
  out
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
