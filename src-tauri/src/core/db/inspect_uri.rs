//! URI encoding, sidecar path helpers, and stale temp-dir cleanup for
//! offline SQLite inspection (`super`).

use std::fs;
use std::path::{Path, PathBuf};

pub(super) const INSPECT_TEMP_PREFIX: &str = "rtwiki-inspect-";

/// Removes stale `rtwiki-inspect-<pid>-<uuid>` directories from the OS temp
/// directory whose owning PID is no longer alive. Never removes directories
/// belonging to a live process (including the current process).
pub fn cleanup_stale_inspect_dirs() -> usize {
  let temp_dir = std::env::temp_dir();
  let Ok(entries) = fs::read_dir(&temp_dir) else {
    return 0;
  };
  let mut removed = 0;
  for entry in entries.flatten() {
    let name = entry.file_name();
    let Some(name_str) = name.to_str() else {
      continue;
    };
    let Some(pid) = parse_inspect_dir_pid(name_str) else {
      continue;
    };
    if pid == std::process::id() || is_process_alive(pid) {
      continue;
    }
    if fs::remove_dir_all(entry.path()).is_ok() {
      removed += 1;
    }
  }
  removed
}

pub(super) fn parse_inspect_dir_pid(dir_name: &str) -> Option<u32> {
  let rest = dir_name.strip_prefix(INSPECT_TEMP_PREFIX)?;
  let (pid_str, _uuid) = rest.split_once('-')?;
  pid_str.parse::<u32>().ok()
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
  const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
  const STILL_ACTIVE: u32 = 259;
  const ERROR_ACCESS_DENIED: u32 = 5;

  #[link(name = "kernel32")]
  extern "system" {
    fn OpenProcess(
      desired_access: u32,
      inherit_handles: i32,
      process_id: u32,
    ) -> *mut std::ffi::c_void;
    fn GetExitCodeProcess(process: *mut std::ffi::c_void, exit_code: *mut u32) -> i32;
    fn CloseHandle(object: *mut std::ffi::c_void) -> i32;
    fn GetLastError() -> u32;
  }

  // SAFETY: Standard Win32 read-only process status query; handle is always
  // closed before returning when non-null.
  unsafe {
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if handle.is_null() {
      return GetLastError() == ERROR_ACCESS_DENIED;
    }
    let mut exit_code: u32 = 0;
    let ok = GetExitCodeProcess(handle, &mut exit_code);
    CloseHandle(handle);
    ok != 0 && exit_code == STILL_ACTIVE
  }
}

#[cfg(not(windows))]
fn is_process_alive(pid: u32) -> bool {
  Path::new(&format!("/proc/{pid}")).exists()
}

/// Returns the sibling SQLite sidecar path (`<db>-wal` or `<db>-journal`).
pub fn sidecar_path(db_path: &Path, suffix: &str) -> PathBuf {
  let mut os = db_path.as_os_str().to_os_string();
  os.push(suffix);
  PathBuf::from(os)
}

/// Builds a percent-encoded SQLite `file:` URI for read-only immutable opens
/// (`?mode=ro&immutable=1`).
///
/// Handles Windows drive letters (`C:\...` -> `file:///C:/...`), verbatim
/// paths (`\\?\C:\...` -> `file:///C:/...`), UNC paths (`\\server\share\...`
/// and `\\?\UNC\server\share\...` -> `file://server/share/...`), and
/// percent-encodes `%`, `?`, `#`, spaces, and non-ASCII UTF-8 bytes.
pub fn build_sqlite_readonly_immutable_uri(path: &Path) -> Result<String, String> {
  let raw = path
    .to_str()
    .ok_or_else(|| "database path is not valid UTF-8 for SQLite URI".to_string())?;
  let normalized = raw.replace('\\', "/");

  let (authority, rest) = if let Some(unc) = normalized.strip_prefix("//?/UNC/") {
    split_unc_authority(unc)?
  } else if let Some(verbatim) = normalized.strip_prefix("//?/") {
    ("", verbatim)
  } else if let Some(unc) = normalized.strip_prefix("//") {
    split_unc_authority(unc)?
  } else {
    ("", normalized.as_str())
  };

  let mut uri = String::with_capacity(raw.len() + 32);
  uri.push_str("file://");
  if !authority.is_empty() {
    percent_encode_into(authority, &mut uri, false);
  }
  if !rest.starts_with('/') {
    uri.push('/');
  }
  percent_encode_into(rest, &mut uri, true);
  uri.push_str("?mode=ro&immutable=1");
  Ok(uri)
}

fn split_unc_authority(unc: &str) -> Result<(&str, &str), String> {
  match unc.find('/') {
    Some(idx) if idx > 0 => Ok((&unc[..idx], &unc[idx..])),
    _ => Err(format!("malformed UNC path for SQLite URI: '{unc}'")),
  }
}

fn percent_encode_into(input: &str, out: &mut String, keep_slash_and_drive: bool) {
  let bytes = input.as_bytes();
  for (i, &b) in bytes.iter().enumerate() {
    let is_drive_colon =
      keep_slash_and_drive && b == b':' && i == 1 && bytes[0].is_ascii_alphabetic();
    let keep = match b {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => true,
      b'/' if keep_slash_and_drive => true,
      _ if is_drive_colon => true,
      _ => false,
    };
    if keep {
      out.push(b as char);
    } else {
      out.push('%');
      out.push(hex_upper(b >> 4));
      out.push(hex_upper(b & 0x0F));
    }
  }
}

fn hex_upper(nibble: u8) -> char {
  match nibble {
    0..=9 => (b'0' + nibble) as char,
    10..=15 => (b'A' + (nibble - 10)) as char,
    _ => '0',
  }
}
