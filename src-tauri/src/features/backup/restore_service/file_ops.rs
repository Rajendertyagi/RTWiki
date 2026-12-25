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

/// Seam for opening the exclusive maintenance connection during a native
/// restore. The production implementation is [`RealRestoreFileOps`]; test
/// doubles override [`Self::open_maintenance`] to inject open/verification
/// failures or deterministic pauses without test-only branches in production
/// code.
pub trait RestoreFileOps: Send + Sync {
  /// Opens the exclusive maintenance connection the native restore owns while
  /// the worker is closed. The default is the real connection; a test double
  /// can override it to force an open or verification failure.
  fn open_maintenance(&self, path: &Path) -> Result<MaintenanceConnection, MaintenanceError> {
    MaintenanceConnection::open(path)
  }
}

/// The production maintenance-connection operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealRestoreFileOps;

impl RestoreFileOps for RealRestoreFileOps {}
