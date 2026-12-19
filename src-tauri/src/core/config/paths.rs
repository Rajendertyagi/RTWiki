use super::constants::{ATTACHMENTS_DIR, BACKUPS_DIR, DATABASE_FILENAME, LOGS_DIR, LOG_FILENAME};
use crate::core::error::{CoreError, Result};
use std::path::{Component, Path, PathBuf};

/// Basenames identifying a compiled portable executable (the browser-first
/// artifact and the desktop shell). Single source of truth for compiled-mode
/// detection (ADR-005, ADR-011). The retired `RTWikiServer.exe` sidecar is
/// deliberately absent: nothing may keep recognising a binary that is no
/// longer shipped.
pub const COMPILED_EXE_BASENAMES: [&str; 2] = ["RTWiki.exe", "RTWiki"];
// ---------------------------------------------------------------------------
// RuntimePaths — port of `resolveRuntimePaths` / `RuntimePaths`
// ---------------------------------------------------------------------------

/// Portable runtime paths, resolved from the executable location (or, in
/// development, from the repository root found by walking up to
/// `package.json`). Never cwd-derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePaths {
  pub exe_dir: PathBuf,
  /// True when running as the compiled portable executable.
  pub compiled: bool,
  pub data_dir: PathBuf,
  pub database_path: PathBuf,
  pub attachments_dir: PathBuf,
  pub backups_dir: PathBuf,
  pub log_dir: PathBuf,
  pub log_path: PathBuf,
  pub frontend_dist_dir: PathBuf,
}

impl RuntimePaths {
  /// Pure constructor from an explicit base directory and mode. This is
  /// the testable core of the port: no environment access.
  ///
  /// - Compiled: frontend assets are the sibling `web/` directory
  ///   (`<exeDir>/web`); data/logs sit beside the executable.
  /// - Development: `exe_dir` is already the repository root (see
  ///   [`find_project_root`]); frontend build output is
  ///   `<repo>/build/web`.
  pub fn from_base(base_dir: &Path, compiled: bool) -> Self {
    let frontend_dist_dir = if compiled {
      base_dir.join("web")
    } else {
      base_dir.join("build").join("web")
    };
    Self {
      exe_dir: base_dir.to_path_buf(),
      compiled,
      data_dir: base_dir.join("data"),
      database_path: base_dir.join("data").join(DATABASE_FILENAME),
      attachments_dir: base_dir.join("data").join(ATTACHMENTS_DIR),
      backups_dir: base_dir.join("data").join(BACKUPS_DIR),
      log_dir: base_dir.join(LOGS_DIR),
      log_path: base_dir.join(LOGS_DIR).join(LOG_FILENAME),
      frontend_dist_dir,
    }
  }
}

/// True when `basename` is one of [`COMPILED_EXE_BASENAMES`].
pub fn is_compiled_exe_basename(basename: &str) -> bool {
  COMPILED_EXE_BASENAMES.contains(&basename)
}

/// Resolve runtime paths from an explicit executable path (pure apart from
/// the `package.json` walk in dev mode). Mirrors `getRuntimeBase` +
/// `resolveRuntimePaths`:
///
/// - basename in [`COMPILED_EXE_BASENAMES`] → compiled, base = exe dir.
/// - otherwise → development: walk up from the exe dir to the directory
///   containing `package.json`; that directory is the base. If none is
///   found, [`find_project_root`] returns the start directory (the
///   TypeScript behaviour), so paths stay exe-relative rather than
///   cwd-relative.
pub fn runtime_paths_for_exe_path(exe_path: &Path) -> Result<RuntimePaths> {
  let exe_dir = exe_path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .map(Path::to_path_buf)
    .unwrap_or_else(|| PathBuf::from("."));
  let basename = exe_path
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  if is_compiled_exe_basename(&basename) {
    return Ok(RuntimePaths::from_base(&exe_dir, true));
  }
  let root = find_project_root(&exe_dir);
  Ok(RuntimePaths::from_base(&root, false))
}

/// Resolve runtime paths for the current process from
/// `std::env::current_exe()` — never from the current working directory.
/// Errors only when the executable path cannot be determined at all
/// (the TypeScript fallback throw in `getRuntimeBase`).
pub fn resolve_runtime_paths() -> Result<RuntimePaths> {
  let exe_path = std::env::current_exe()
    .map_err(|e| CoreError::Config(format!("could not determine executable path: {e}")))?;
  runtime_paths_for_exe_path(&exe_path)
}

/// Lexical normalisation (`.`/`..` resolved without touching the
/// filesystem), standing in for Node `path.join` normalisation. Shared
/// by the static-file fallback (per-request resolved paths) and
/// `AppState` (the frontend root, normalised once at construction).
pub fn normalize_path(path: &Path) -> PathBuf {
  let mut out = PathBuf::new();
  for component in path.components() {
    match component {
      Component::RootDir => out.push(Path::new("/")),
      Component::Prefix(prefix) => out.push(prefix.as_os_str()),
      Component::CurDir => {}
      Component::ParentDir => match out.components().next_back() {
        // Pop a real directory component.
        Some(Component::Normal(_)) => {
          out.pop();
        }
        // Clamp at a root or drive prefix, like Node's `path.join`
        // (`C:\..\..\x` and `/../../x` both stay rooted).
        Some(Component::RootDir | Component::Prefix(_)) => {}
        // A leading `..` on a relative path is kept (`../..` stays `../..`).
        _ => out.push(".."),
      },
      Component::Normal(part) => out.push(part),
    }
  }
  out
}

/// Walk up from `start` to the directory containing `package.json`.
/// Returns `start` unchanged when no ancestor contains one (matching
/// `findProjectRoot` in `config/index.ts`).
pub fn find_project_root(start: &Path) -> PathBuf {
  let mut dir = start.to_path_buf();
  loop {
    if dir.join("package.json").exists() {
      return dir;
    }
    match dir.parent() {
      Some(parent) if parent != dir => dir = parent.to_path_buf(),
      _ => return start.to_path_buf(),
    }
  }
}
