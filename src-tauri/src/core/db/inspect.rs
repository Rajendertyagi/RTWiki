//! Offline non-mutating SQLite inspection opener.
//!
//! Distinct from runtime SQLite-managed WAL connections (such as
//! `restore_service/ledger/connection.rs` and `DbWorker`), this module is used
//! exclusively for offline inspection: port probing, pre-startup admission,
//! offline control-ledger reads, generation reads, restore proof, staged
//! page-size verification, and backup validation.
//!
//! Never imposes RTWiki baseline admission automatically (`F06`) so ordinary
//! SQLite databases (for example `quick_check_file` and the control ledger)
//! can be inspected cleanly without mutating the source files or creating
//! `-wal`/`-shm` sidecars.
//!
//! ## Platform ownership contract
//! - **Windows (`#[cfg(windows)]`):** acquires mandatory OS write-exclusion
//!   handles (`FILE_SHARE_READ` only) on `<db>` and any `-wal`/`-journal`
//!   sidecar for the full lifetime of [`InspectConnection`]. Any active writer
//!   fails immediately with `ERROR_SHARING_VIOLATION` (`IoOrLockError`), and
//!   new writers, renames, or deletes are blocked while our read-only SQLite
//!   connection reads.
//!   - Quiescent fast path (no `-journal`, and `-wal` absent or 0 bytes): opens
//!     directly via a percent-encoded SQLite `file:` URI with
//!     `mode=ro&immutable=1` — zero copies, zero `-shm`/`-wal` creation, zero
//!     disk writes.
//!   - Active-journal path (non-empty `-wal` or any `-journal`): copies `<db>`
//!     and its matching `-wal`/`-journal` (never `-shm`) into a PID+UUID-scoped
//!     OS temp directory owned by an RAII `Drop` guard, opens **the private copy
//!     only** read-write to execute recovery, then sets `PRAGMA query_only = ON`.
//! - **Non-Windows (`#[cfg(not(windows))]`):** RTWiki is a Windows-only desktop
//!   target; non-Windows inspection fails closed with `IoOrLockError` rather
//!   than relying on advisory locks or unguarded copies.

#[path = "inspect_uri.rs"]
mod inspect_uri;

use inspect_uri::INSPECT_TEMP_PREFIX;
pub use inspect_uri::{
  build_sqlite_readonly_immutable_uri, cleanup_stale_inspect_dirs, sidecar_path,
};

use rusqlite::{Connection, OpenFlags};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_LEN: usize = 100;

static MAIN_DB_COPY_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Total number of private main-database copies performed by
/// [`open_for_inspection`] in this process (used for `G8` startup verification).
pub fn main_db_copy_count() -> usize {
  MAIN_DB_COPY_COUNT.load(Ordering::Relaxed)
}

/// RAII temp directory guard for private active-journal inspection copies.
/// Declared *after* `Connection` in [`InspectConnection`] so Rust's drop order
/// closes the SQLite connection before removing the temp directory.
struct TempInspectDir {
  path: PathBuf,
}

impl TempInspectDir {
  fn create() -> io::Result<Self> {
    let dir_name = format!(
      "{INSPECT_TEMP_PREFIX}{}-{}",
      std::process::id(),
      uuid::Uuid::new_v4()
    );
    let path = std::env::temp_dir().join(dir_name);
    fs::create_dir_all(&path)?;
    Ok(Self { path })
  }

  fn path(&self) -> &Path {
    &self.path
  }
}

impl Drop for TempInspectDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.path);
  }
}

/// An open, read-only, non-mutating SQLite inspection handle.
///
/// Field drop order is load-bearing:
/// 1. `conn` closes SQLite handles first.
/// 2. `_temp_dir` deletes the private copy directory (if any) once SQLite has
///    released its handles.
/// 3. `_locks` releases Windows `FILE_SHARE_READ` write-exclusion handles last.
pub struct InspectConnection {
  conn: Connection,
  _temp_dir: Option<TempInspectDir>,
  _locks: Vec<File>,
  copied_main_db: bool,
}

impl InspectConnection {
  /// The underlying read-only SQLite connection (`PRAGMA query_only = ON` or
  /// `mode=ro&immutable=1`).
  pub fn conn(&self) -> &Connection {
    &self.conn
  }

  /// True when the active-journal path copied the main database into a private
  /// temp directory; false on the Windows zero-copy quiescent fast path.
  pub fn copied_main_db(&self) -> bool {
    self.copied_main_db
  }
}

/// Outcome of attempting an offline non-mutating SQLite inspection open.
pub enum InspectOpen {
  /// The target database file does not exist.
  Missing,
  /// The target database file exists but is 0 bytes with no active journal.
  EmptyFile,
  /// Opened cleanly for read-only inspection without mutating original files.
  Ready(InspectConnection),
  /// The file exists and is non-empty, but lacks a valid 100-byte SQLite header.
  CorruptHeader(String),
  /// Permissions, Windows sharing violation, lock contention, quiescence
  /// failure, or temp-copy I/O error. Callers must fail closed.
  IoOrLockError(String),
}

/// Validates the first 100 bytes of an already-opened database file handle.
fn classify_header(file: &mut File, len: u64, path: &Path) -> Option<InspectOpen> {
  if len < SQLITE_HEADER_LEN as u64 {
    return Some(InspectOpen::CorruptHeader(format!(
      "database '{}' is truncated ({len} bytes; SQLite header requires at least {SQLITE_HEADER_LEN} bytes)",
      path.display()
    )));
  }
  let mut header = [0u8; SQLITE_HEADER_LEN];
  if let Err(err) = file.read_exact(&mut header) {
    return Some(InspectOpen::IoOrLockError(format!(
      "failed to read SQLite header from '{}': {err}",
      path.display()
    )));
  }
  if &header[..16] != SQLITE_HEADER_MAGIC {
    return Some(InspectOpen::CorruptHeader(format!(
      "database '{}' does not start with the SQLite 3 header magic",
      path.display()
    )));
  }
  None
}

/// Copies a held `File` from offset 0 into `dest_path` using a buffered copy.
fn copy_from_handle(src: &mut File, dest_path: &Path) -> io::Result<()> {
  use std::io::Seek;
  src.seek(io::SeekFrom::Start(0))?;
  let mut dst = OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(dest_path)?;
  io::copy(src, &mut dst)?;
  dst.flush()?;
  Ok(())
}

/// Opens a private copy of `<db>` (with its matching `-wal` and/or `-journal`
/// sidecars, never `-shm`) in `READ_WRITE` mode, executes a probe query so
/// SQLite runs WAL/rollback recovery on the private copy, then switches the
/// connection to `PRAGMA query_only = ON`.
fn open_private_recovered_copy(
  mut main_file: File,
  mut wal_file: Option<File>,
  mut journal_file: Option<File>,
  mut extra_locks: Vec<File>,
) -> InspectOpen {
  let temp_dir = match TempInspectDir::create() {
    Ok(dir) => dir,
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "failed to create private inspection temp directory: {err}"
      ));
    }
  };
  let copy_db = temp_dir.path().join("inspect.sqlite");
  if let Err(err) = copy_from_handle(&mut main_file, &copy_db) {
    return InspectOpen::IoOrLockError(format!(
      "failed to copy database into private inspection directory: {err}"
    ));
  }
  MAIN_DB_COPY_COUNT.fetch_add(1, Ordering::Relaxed);
  if let Some(ref mut wal) = wal_file {
    let copy_wal = sidecar_path(&copy_db, "-wal");
    if let Err(err) = copy_from_handle(wal, &copy_wal) {
      return InspectOpen::IoOrLockError(format!(
        "failed to copy -wal sidecar into private inspection directory: {err}"
      ));
    }
  }
  if let Some(ref mut journal) = journal_file {
    let copy_journal = sidecar_path(&copy_db, "-journal");
    if let Err(err) = copy_from_handle(journal, &copy_journal) {
      return InspectOpen::IoOrLockError(format!(
        "failed to copy -journal sidecar into private inspection directory: {err}"
      ));
    }
  }

  let conn = match Connection::open_with_flags(
    &copy_db,
    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
  ) {
    Ok(conn) => conn,
    Err(err) => {
      return InspectOpen::IoOrLockError(format!("failed to open private inspection copy: {err}"));
    }
  };

  // Probe query triggers SQLite WAL or rollback-journal recovery on the
  // private copy while the originals remain untouched.
  let probe_res: rusqlite::Result<Option<i64>> = conn
    .query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |r| r.get(0))
    .map(Some)
    .or_else(|e| match e {
      rusqlite::Error::QueryReturnedNoRows => Ok(None),
      other => Err(other),
    });
  if let Err(err) = probe_res {
    let msg = format!("failed to recover private inspection copy: {err}");
    if let rusqlite::Error::SqliteFailure(code, _) = &err {
      if matches!(
        code.code,
        rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
      ) {
        return InspectOpen::CorruptHeader(msg);
      }
    }
    return InspectOpen::IoOrLockError(msg);
  }
  if let Err(err) = conn.execute_batch("PRAGMA query_only = ON;") {
    return InspectOpen::IoOrLockError(format!(
      "failed to set query_only on private inspection copy: {err}"
    ));
  }

  extra_locks.push(main_file);
  if let Some(wal) = wal_file {
    extra_locks.push(wal);
  }
  if let Some(journal) = journal_file {
    extra_locks.push(journal);
  }

  InspectOpen::Ready(InspectConnection {
    conn,
    _temp_dir: Some(temp_dir),
    _locks: extra_locks,
    copied_main_db: true,
  })
}

/// Opens `path` for offline non-mutating SQLite inspection.
#[cfg(windows)]
pub fn open_for_inspection(path: &Path) -> InspectOpen {
  use std::os::windows::fs::OpenOptionsExt;
  const FILE_SHARE_READ: u32 = 0x0000_0001;

  let mut main_file = match OpenOptions::new()
    .read(true)
    .share_mode(FILE_SHARE_READ)
    .open(path)
  {
    Ok(file) => file,
    Err(err) if err.kind() == io::ErrorKind::NotFound => return InspectOpen::Missing,
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "cannot acquire read-only write-exclusion handle on '{}': {err}",
        path.display()
      ));
    }
  };

  let main_len = match main_file.metadata() {
    Ok(meta) => meta.len(),
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "cannot stat database '{}': {err}",
        path.display()
      ));
    }
  };

  let wal_path = sidecar_path(path, "-wal");
  let journal_path = sidecar_path(path, "-journal");

  let (wal_file, wal_len) = match OpenOptions::new()
    .read(true)
    .share_mode(FILE_SHARE_READ)
    .open(&wal_path)
  {
    Ok(file) => match file.metadata() {
      Ok(meta) => (Some(file), meta.len()),
      Err(err) => {
        return InspectOpen::IoOrLockError(format!(
          "cannot stat -wal sidecar '{}': {err}",
          wal_path.display()
        ));
      }
    },
    Err(err) if err.kind() == io::ErrorKind::NotFound => (None, 0),
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "cannot acquire write-exclusion handle on -wal '{}': {err}",
        wal_path.display()
      ));
    }
  };

  let journal_file = match OpenOptions::new()
    .read(true)
    .share_mode(FILE_SHARE_READ)
    .open(&journal_path)
  {
    Ok(file) => Some(file),
    Err(err) if err.kind() == io::ErrorKind::NotFound => None,
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "cannot acquire write-exclusion handle on -journal '{}': {err}",
        journal_path.display()
      ));
    }
  };

  let has_active_journal = wal_len > 0 || journal_file.is_some();

  if main_len == 0 && !has_active_journal {
    return InspectOpen::EmptyFile;
  }

  if let Some(outcome) = classify_header(&mut main_file, main_len, path) {
    return outcome;
  }

  if has_active_journal {
    return open_private_recovered_copy(main_file, wal_file, journal_file, Vec::new());
  }

  // Quiescent fast path: no -journal and no non-empty -wal while FILE_SHARE_READ
  // handles are held. Open directly with mode=ro&immutable=1 (zero copies,
  // zero -shm/-wal creation, zero disk writes).
  let uri = match build_sqlite_readonly_immutable_uri(path) {
    Ok(uri) => uri,
    Err(err) => return InspectOpen::IoOrLockError(err),
  };

  let conn = match Connection::open_with_flags(
    &uri,
    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
  ) {
    Ok(conn) => conn,
    Err(err) => {
      return InspectOpen::IoOrLockError(format!(
        "failed to open quiescent database '{}' via immutable URI: {err}",
        path.display()
      ));
    }
  };

  let mut locks = vec![main_file];
  if let Some(wal) = wal_file {
    locks.push(wal);
  }
  InspectOpen::Ready(InspectConnection {
    conn,
    _temp_dir: None,
    _locks: locks,
    copied_main_db: false,
  })
}

/// Offline non-mutating SQLite inspection is supported only on Windows
/// (`FILE_SHARE_READ` mandatory write exclusion). Non-Windows targets fail
/// closed rather than relying on advisory locks or unguarded copies.
#[cfg(not(windows))]
pub fn open_for_inspection(_path: &Path) -> InspectOpen {
  InspectOpen::IoOrLockError(
    "offline non-mutating SQLite inspection is only supported on Windows".to_string(),
  )
}

#[cfg(test)]
#[path = "inspect_tests.rs"]
mod tests;
