use crate::features::backup::{restore_gate, RestoreGate};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Fallback when the settings table is missing or corrupt. Must match
/// DEFAULT_PORT in src/shared/constants/index.ts.
pub const DEFAULT_PORT: u16 = 8080;
/// Sidecar executable name beside the shell. Must match COMPILED_EXE_BASENAMES.
pub const SIDECAR_FILENAME: &str = "RTWikiServer.exe";
/// Database filename inside data/. Must match DATABASE_FILENAME in shared constants.
pub const DATABASE_FILENAME: &str = "rtwiki.sqlite";
// Setting keys. Must match SETTINGS_KEY_* in src/shared/constants/index.ts.
// The port key and `configured_port` remain for the sidecar rollback path and
// its unit tests; the embedded shell reads the port through
// `shell::startup::probe_port` (the same read-only probe).
#[allow(dead_code)]
pub const SETTINGS_KEY_SERVER_PORT: &str = "server.port";
pub const SETTINGS_KEY_CLOSE_BEHAVIOR: &str = "desktop.closeBehavior";
pub const SETTINGS_KEY_WINDOW_GEOMETRY: &str = "window.geometry";
/// Short timeout for the shell's settings reads/writes. A busy DB must never
/// make the close button feel slow — the remembered value is used instead.
pub const SETTINGS_BUSY_TIMEOUT: Duration = Duration::from_millis(250);
/// Window close behavior (mirrors CloseBehavior in shared constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseBehavior {
  Ask,
  Minimize,
  Quit,
}
/// Path to the settings database.
pub fn database_path(exe_dir: &Path) -> PathBuf {
  exe_dir.join("data").join(DATABASE_FILENAME)
}

/// Reads one raw setting value from the SQLite settings table. Returns None on
/// ANY failure — missing DB (first launch or mid-restore swap), missing table,
/// busy/locked DB, or a malformed row. Callers fall back to a remembered value.
/// A read-only connection with a short busy timeout keeps this off the close
/// path's critical section and never panics.
pub fn read_setting(exe_dir: &Path, key: &str) -> Option<String> {
  read_setting_with_gate(exe_dir, key, restore_gate())
}

/// [`read_setting`] against an explicit restore gate (tests pass an isolated
/// one). While a restore is swapping the database file this fails fast
/// instead of opening a half-renamed database: the caller falls back to its
/// remembered value, and the shell never creates `-wal`/`-shm` inside the
/// copy window. In sidecar mode the restore runs in the sidecar process, so
/// the shell's gate is never held and behaviour is unchanged.
pub fn read_setting_with_gate(exe_dir: &Path, key: &str, gate: &RestoreGate) -> Option<String> {
  if gate.is_swapping() {
    return None;
  }
  let path = database_path(exe_dir);
  // Restore swaps the DB file out from under us; check existence first so an
  // absent file is a clean fallback, not an error we have to unwrap around.
  if !path.exists() {
    return None;
  }
  let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
  conn.busy_timeout(SETTINGS_BUSY_TIMEOUT).ok()?;
  let value: String = conn
    .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
      row.get(0)
    })
    .ok()?;
  Some(value)
}

/// Writes one setting value (upsert). Best-effort: returns false on any error
/// so callers can skip quietly. Used only for window geometry by the shell.
pub fn write_setting(exe_dir: &Path, key: &str, value: &str) -> bool {
  write_setting_with_gate(exe_dir, key, value, restore_gate())
}

/// [`write_setting`] against an explicit restore gate; see
/// [`read_setting_with_gate`] for why the swap fails fast.
pub fn write_setting_with_gate(exe_dir: &Path, key: &str, value: &str, gate: &RestoreGate) -> bool {
  if gate.is_swapping() {
    return false;
  }
  let path = database_path(exe_dir);
  if !path.exists() {
    return false;
  }
  // Read-write WITHOUT create: a restore can swap the database out between the
  // existence check and this open, and a plain `Connection::open` would then
  // recreate it as an empty 0-byte file. A vanished database is a skip, exactly
  // like the missing-file case above.
  let conn = match Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE) {
    Ok(conn) => conn,
    Err(_) => return false,
  };
  if conn.busy_timeout(SETTINGS_BUSY_TIMEOUT).is_err() {
    return false;
  }
  conn
    .execute(
      "INSERT INTO settings (key, value) VALUES (?1, ?2) \
       ON CONFLICT(key) DO UPDATE SET value = excluded.value",
      [key, value],
    )
    .is_ok()
}
/// Effective listening port: the settings-table value when valid, else the
/// remembered value. A missing/corrupt/busy DB can never block startup.
/// Kept for the sidecar rollback path; the embedded shell uses
/// `shell::startup::probe_port`.
#[allow(dead_code)]
pub fn configured_port(exe_dir: &Path, remembered: u16) -> u16 {
  match read_setting(exe_dir, SETTINGS_KEY_SERVER_PORT) {
    Some(raw) => match serde_json::from_str::<u16>(&raw) {
      Ok(port) if (1024..=65535).contains(&port) => port,
      _ => remembered,
    },
    None => remembered,
  }
}

/// Window close behavior, read fresh on every close so Settings changes apply
/// immediately. Any failure falls back to the remembered value.
pub fn close_behavior(exe_dir: &Path, remembered: CloseBehavior) -> CloseBehavior {
  match read_setting(exe_dir, SETTINGS_KEY_CLOSE_BEHAVIOR) {
    Some(raw) => match serde_json::from_str::<String>(&raw).as_deref() {
      Ok("minimize") => CloseBehavior::Minimize,
      Ok("quit") => CloseBehavior::Quit,
      Ok("ask") => CloseBehavior::Ask,
      _ => remembered,
    },
    None => remembered,
  }
}
