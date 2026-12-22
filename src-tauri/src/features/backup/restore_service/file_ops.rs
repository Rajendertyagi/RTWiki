use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Name of the temporary file a restore copy writes beside the live database
/// before renaming it into place. A crash mid-copy leaves this file (never a
/// truncated live database), and startup refuses to silently create an empty
/// wiki when it finds one with no live database.
pub const RESTORE_PARTIAL_FILENAME: &str = "rtwiki.restore-partial";

/// Chunk size of the identity hash pass.
const IDENTITY_CHUNK_BYTES: usize = 1024 * 1024;

/// A connection the restore owns exclusively while the `DbWorker` is closed
/// (plan §3.1). SQLite requires exclusive control of the destination
/// connection for the duration of an active backup operation, so this is
/// deliberately not an ordinary worker job.
///
/// Opened **read-write without create**: a restore must never bring a database
/// into existence. `synchronous = FULL` is applied and verified, and the busy
/// timeout is set, because the destination connection's settings decide how
/// durably the copy lands and how long a BUSY step is retried internally.
pub struct MaintenanceConnection {
  conn: Connection,
}

/// Why the maintenance connection could not be opened.
#[derive(Debug)]
pub enum MaintenanceError {
  Sqlite(rusqlite::Error),
  /// The connection opened but its required settings did not take effect.
  NotVerified(String),
}

impl std::fmt::Display for MaintenanceError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      MaintenanceError::Sqlite(err) => write!(f, "{err}"),
      MaintenanceError::NotVerified(detail) => f.write_str(detail),
    }
  }
}

impl std::error::Error for MaintenanceError {}

impl From<rusqlite::Error> for MaintenanceError {
  fn from(err: rusqlite::Error) -> Self {
    MaintenanceError::Sqlite(err)
  }
}

impl MaintenanceConnection {
  /// Opens `path` read-write without create and verifies the settings that
  /// decide restore durability: `journal_mode = WAL`, `synchronous = FULL`,
  /// `foreign_keys = ON`, and `busy_timeout`.
  pub fn open(path: &Path) -> Result<Self, MaintenanceError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
    let current_mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    let journal_mode = if current_mode.eq_ignore_ascii_case("wal") {
      current_mode
    } else {
      conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?
    };
    if !journal_mode.eq_ignore_ascii_case("wal") {
      return Err(MaintenanceError::NotVerified(format!(
        "the restore maintenance connection did not take journal_mode = WAL (got '{journal_mode}')"
      )));
    }
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")?;
    let synchronous = read_pragma(&conn, "synchronous");
    if synchronous != Some(SYNCHRONOUS_FULL) {
      return Err(MaintenanceError::NotVerified(format!(
        "the restore maintenance connection did not take synchronous = FULL (got {synchronous:?})"
      )));
    }
    let foreign_keys = read_pragma(&conn, "foreign_keys");
    if foreign_keys != Some(1) {
      return Err(MaintenanceError::NotVerified(format!(
        "the restore maintenance connection did not take foreign_keys = ON (got {foreign_keys:?})"
      )));
    }
    let busy_timeout = read_pragma(&conn, "busy_timeout");
    if busy_timeout != Some(BUSY_TIMEOUT_MS) {
      return Err(MaintenanceError::NotVerified(format!(
        "the restore maintenance connection did not take busy_timeout = {BUSY_TIMEOUT_MS} (got {busy_timeout:?})"
      )));
    }
    Ok(Self { conn })
  }

  /// The connection for reads and for the Backup API's source side.
  pub fn connection(&self) -> &Connection {
    &self.conn
  }

  /// The connection for writes and for the Backup API's destination side.
  pub fn connection_mut(&mut self) -> &mut Connection {
    &mut self.conn
  }

  /// Checkpoints the destination after a committed restore. Non-fatal for the
  /// restore itself: a busy checkpoint still leaves the journal committed, and
  /// startup treats that as restored-with-warning. Returns `(busy, log,
  /// checkpointed)` exactly as SQLite reports it.
  pub fn checkpoint_truncate(&self) -> rusqlite::Result<(i64, i64, i64)> {
    self
      .conn
      .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
      })
  }

  /// Closes the connection, reporting a close failure instead of ignoring it.
  pub fn close(self) -> rusqlite::Result<()> {
    self.conn.close().map_err(|(_, err)| err)
  }
}

/// The size and SHA-256 of a file, read once. This is the exact identity the
/// control ledger records for a preserved artifact and for each file of a
/// quarantine manifest.
pub fn file_size_and_sha256(path: &Path) -> std::io::Result<(u64, String)> {
  let mut file = std::fs::File::open(path)?;
  let mut hasher = Sha256::new();
  let mut buffer = vec![0u8; IDENTITY_CHUNK_BYTES];
  let mut total: u64 = 0;
  loop {
    let read = file.read(&mut buffer)?;
    if read == 0 {
      break;
    }
    hasher.update(&buffer[..read]);
    total += read as u64;
  }
  Ok((total, hex_digest(&hasher.finalize())))
}

/// Lowercase hex for a digest.
pub fn hex_digest(digest: &[u8]) -> String {
  use std::fmt::Write as _;
  let mut text = String::with_capacity(digest.len() * 2);
  for byte in digest {
    let _ = write!(text, "{byte:02x}");
  }
  text
}

/// The filesystem operations a restore performs. The real implementation is
/// [`RealRestoreFileOps`]; the trait is the Rust counterpart of the
/// `mock.module('node:fs', ...)` seam Bun's rollback tests use
/// (`tests/backup-restore-rollback.test.ts:104-107`), so a copy failure can
/// be forced deterministically without a test-only branch in production
/// code.
pub trait RestoreFileOps: Send + Sync {
  fn exists(&self, path: &Path) -> bool;
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64>;
  fn remove_file(&self, path: &Path) -> std::io::Result<()>;

  /// Whether [`Self::copy`] is a full filesystem copy that can block for
  /// minutes on a multi-GB database. The production implementation is, so the
  /// restore runs it on a blocking thread; the in-memory test doubles are
  /// not, so their recorded calls stay on the test task.
  fn copy_is_blocking(&self) -> bool {
    false
  }

  /// Opens the exclusive maintenance connection the native restore owns while
  /// the worker is closed. The default is the real connection; a test double
  /// can override it to force an open or verification failure.
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    MaintenanceConnection::open(path)
  }
}

/// The production filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealRestoreFileOps;

/// Copies `from` to `to` durably: the bytes go to
/// [`RESTORE_PARTIAL_FILENAME`] beside the destination, are flushed with
/// `sync_all`, and only a complete, flushed file is renamed onto the
/// destination.
///
/// A plain copy straight onto the live path is not crash-safe: a crash
/// mid-copy leaves a truncated live database, and a crash after the sidecars
/// were renamed away leaves no live database at all -- the next start would
/// then migrate an empty file and report a clean, empty wiki. With this
/// ordering the live path is either the previous database or the complete new
/// one; a crash leaves the partial file behind for startup to report.
pub fn durable_copy(from: &Path, to: &Path) -> std::io::Result<u64> {
  let partial = to.with_file_name(RESTORE_PARTIAL_FILENAME);
  let result = (|| {
    let mut source = std::fs::File::open(from)?;
    let mut destination = std::fs::File::create(&partial)?;
    let copied = std::io::copy(&mut source, &mut destination)?;
    destination.sync_all()?;
    drop(destination);
    std::fs::rename(&partial, to)?;
    Ok(copied)
  })();
  if result.is_err() {
    // Best effort: the caller rolls back to the previous database, and a
    // stale partial would otherwise refuse the next start.
    let _ = std::fs::remove_file(&partial);
  }
  result
}

impl RestoreFileOps for RealRestoreFileOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    durable_copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
      Ok(()) => Ok(()),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(err) => Err(err),
    }
  }
  fn copy_is_blocking(&self) -> bool {
    true
  }
}
