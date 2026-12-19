//! The shell's synchronous access to the SQLite `settings` table.
//!
//! Moved here when sidecar mode was retired (Phase 0b). The embedded backend
//! owns the database through its [`DbWorker`], but the shell still needs a few
//! values synchronously on the UI thread (close behaviour, window geometry)
//! before and outside the async runtime; Phase 1 replaces these helpers with
//! `DbWorker` requests.
//!
//! Reads and writes use a short-lived connection with a short busy timeout:
//! a busy, missing or mid-restore database must never make the close button
//! feel slow, so every failure falls back to the caller's remembered value.
//!
//! [`DbWorker`]: crate::core::db::DbWorker

use crate::core::config::{DATABASE_FILENAME, SETTINGS_KEY_CLOSE_BEHAVIOR};
use crate::features::backup::{restore_gate, RestoreGate};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The shell-owned settings key for the saved window geometry. It is not part
/// of the shared TypeScript constants: only the shell reads and writes it.
pub const SETTINGS_KEY_WINDOW_GEOMETRY: &str = "window.geometry";
/// Short timeout for the shell's settings reads/writes. A busy DB must never
/// make the close button feel slow - the remembered value is used instead.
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
/// ANY failure - missing DB (first launch or mid-restore swap), missing table,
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
/// copy window.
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

#[cfg(test)]
mod tests {
  use super::*;
  use std::fs;
  use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
  use std::time::Instant;

  static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

  struct TestDb {
    dir: PathBuf,
  }

  impl TestDb {
    /// A test directory with `data/` created but no database file, as on first
    /// launch or while a restore has the database swapped out.
    fn without_db() -> Self {
      let dir = std::env::temp_dir().join(format!(
        "rtwiki-shell-settings-test-{}-{}",
        std::process::id(),
        TEST_COUNTER.fetch_add(1, AtomicOrdering::SeqCst)
      ));
      fs::create_dir_all(dir.join("data")).unwrap();
      Self { dir }
    }

    fn new() -> Self {
      let db = Self::without_db();
      let conn = Connection::open(database_path(&db.dir)).unwrap();
      conn
        .execute(
          "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
          [],
        )
        .unwrap();
      drop(conn);
      db
    }

    fn set(&self, key: &str, value: &str) {
      let conn = Connection::open(database_path(&self.dir)).unwrap();
      conn
        .execute(
          "INSERT INTO settings (key, value) VALUES (?1, ?2) \
           ON CONFLICT(key) DO UPDATE SET value = excluded.value",
          [key, value],
        )
        .unwrap();
    }
  }

  impl Drop for TestDb {
    fn drop(&mut self) {
      let _ = fs::remove_dir_all(&self.dir);
    }
  }

  #[test]
  fn reads_close_behavior_from_db() {
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    assert_eq!(
      close_behavior(&db.dir, CloseBehavior::Ask),
      CloseBehavior::Quit
    );
  }

  #[test]
  fn falls_back_to_remembered_value_when_db_missing() {
    // First launch / mid-restore swap: no DB file at all.
    let dir = std::env::temp_dir().join(format!("rtwiki-shell-nodb-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("data")).unwrap();
    assert_eq!(
      close_behavior(&dir, CloseBehavior::Minimize),
      CloseBehavior::Minimize
    );
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn falls_back_when_value_is_corrupt() {
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"bogus\"");
    assert_eq!(
      close_behavior(&db.dir, CloseBehavior::Ask),
      CloseBehavior::Ask
    );
  }

  #[test]
  fn restore_swap_read_falls_back_without_panic() {
    // Simulate a restore: DB present, then removed mid-read. The read must
    // return the remembered value, never panic.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    // Remove the DB file (restore swap) - read_setting checks existence first.
    let _ = fs::remove_file(database_path(&db.dir));
    let result = std::panic::catch_unwind(|| close_behavior(&db.dir, CloseBehavior::Ask));
    assert!(result.is_ok(), "settings read panicked during restore swap");
    assert_eq!(result.unwrap(), CloseBehavior::Ask);
  }

  #[test]
  fn close_path_is_bounded_when_db_is_busy() {
    // Hold a write lock on the DB, then read with the short busy timeout. The
    // read must return within a bounded time using the remembered value.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    let conn = Connection::open(database_path(&db.dir)).unwrap();
    conn.execute("BEGIN IMMEDIATE", []).unwrap(); // hold the write lock
    let start = Instant::now();
    let behavior = close_behavior(&db.dir, CloseBehavior::Ask);
    let elapsed = start.elapsed();
    drop(conn);
    // The short busy timeout (250ms) bounds this well under a second.
    assert!(
      elapsed < Duration::from_secs(2),
      "close read took too long: {elapsed:?}"
    );
    // With the lock held the read may fail and fall back, or succeed - either
    // is fine; the point is it returned promptly and did not panic.
    let _ = behavior;
  }

  #[test]
  fn shell_reads_and_writes_the_same_db() {
    // Write geometry via the shell's write helper, read it back, and confirm
    // an unrelated settings row coexists.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"");
    assert!(write_setting(
      &db.dir,
      SETTINGS_KEY_WINDOW_GEOMETRY,
      "{\"x\":10}"
    ));
    let raw = read_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY).unwrap();
    assert_eq!(raw, "{\"x\":10}");
    // The close-behavior row is untouched by the geometry write.
    assert_eq!(
      close_behavior(&db.dir, CloseBehavior::Ask),
      CloseBehavior::Quit
    );
  }

  #[test]
  fn a_write_does_not_create_a_missing_database() {
    // A restore can remove the database between the existence check and the
    // open. The write opens read-write without CREATE, so it must skip instead
    // of leaving an empty 0-byte database behind.
    let db = TestDb::without_db();
    let gate = crate::features::backup::RestoreGate::new();
    assert!(!write_setting_with_gate(
      &db.dir,
      SETTINGS_KEY_WINDOW_GEOMETRY,
      "{\"x\":1}",
      &gate
    ));
    assert!(
      !database_path(&db.dir).exists(),
      "the write attempt created the database"
    );
  }

  #[test]
  fn a_write_succeeds_under_the_gate() {
    let db = TestDb::new();
    let gate = crate::features::backup::RestoreGate::new();
    assert!(write_setting_with_gate(
      &db.dir,
      SETTINGS_KEY_WINDOW_GEOMETRY,
      "{\"x\":1}",
      &gate
    ));
    assert_eq!(
      read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate).as_deref(),
      Some("{\"x\":1}")
    );
  }

  #[test]
  fn settings_fail_fast_while_a_restore_is_swapping() {
    // The shell's synchronous settings access must not open the database file
    // while a restore is moving/copying it. An isolated gate keeps this test
    // independent of the process-wide one.
    let db = TestDb::new();
    db.set(SETTINGS_KEY_WINDOW_GEOMETRY, "{\"x\":10}");
    let gate = crate::features::backup::RestoreGate::new();
    let swap = gate.begin_swap();
    assert_eq!(
      read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate),
      None
    );
    assert!(!write_setting_with_gate(
      &db.dir,
      SETTINGS_KEY_WINDOW_GEOMETRY,
      "{\"x\":20}",
      &gate
    ));
    // Nothing was written during the swap.
    assert_eq!(
      read_setting(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY).as_deref(),
      Some("{\"x\":10}")
    );
    drop(swap);
    // Once the swap ends both work again.
    assert!(write_setting_with_gate(
      &db.dir,
      SETTINGS_KEY_WINDOW_GEOMETRY,
      "{\"x\":20}",
      &gate
    ));
    assert_eq!(
      read_setting_with_gate(&db.dir, SETTINGS_KEY_WINDOW_GEOMETRY, &gate).as_deref(),
      Some("{\"x\":20}")
    );
  }
}
