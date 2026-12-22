//! The restore control ledger (ADR-061, plan §3.4/§7.5).
//!
//! One minimal SQLite database in `data/` holds restore operation state and
//! history: a single operation table, short-lived connections and no
//! long-running worker. It replaces the two JSON records (`restore-journal.json`
//! and `restore-operations.json`) once the native restore path is activated; it
//! stores operational metadata only (ids, filenames, generations, sizes,
//! hashes) and never notes, attachments or other user content.
//!
//! Durability: `WAL` with `synchronous = FULL`. In the pinned SQLite Windows
//! VFS the directory-sync request is ignored, so `DELETE + synchronous = EXTRA`
//! cannot deliver its extra directory guarantee here; WAL + FULL is SQLite's
//! documented stronger transaction durability. Every connection is opened by
//! [`open_control_connection`] and the setting is verified, never assumed.
//!
//! Fail closed: a ledger that exists but cannot be read, carries an unknown
//! schema version, or is only partially initialized is
//! [`ControlLedgerRead::Unusable`] or [`ControlLedgerRead::Uninitialized`] -
//! it is never silently reset to empty history. A missing file is genuinely
//! absent history ([`ControlLedgerRead::Absent`]) and is created on first use.

use crate::core::config::{
  RESTORE_CONTROL_FILENAME, RESTORE_CONTROL_RETAINED_OPERATIONS, RESTORE_CONTROL_SCHEMA_VERSION,
};
use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// `data/restore-control.sqlite`.
pub fn control_ledger_path(data_dir: &Path) -> PathBuf {
  data_dir.join(RESTORE_CONTROL_FILENAME)
}

/// The durable stage of one restore operation.
///
/// `NeedsRecovery` is terminal for the operation's own execution but still
/// **unresolved** for startup: it waits for the operator, so it keeps deciding
/// the reconciliation matrix instead of becoming history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerStage {
  /// The request was accepted and recorded before the 202.
  Accepted,
  /// The private candidate was staged and validated.
  Staged,
  /// The live database is being preserved.
  Preserving,
  /// The staged candidate is being copied into the live database.
  Restoring,
  /// The copy committed; the live database is being verified.
  Verifying,
  /// Terminal: the restored generation is committed and verified.
  Succeeded,
  /// Terminal: the restore did not happen and the database is settled.
  Failed,
  /// Terminal for execution, unresolved for startup: the database needs
  /// recovery before RTWiki may serve again.
  NeedsRecovery,
}

impl LedgerStage {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Accepted => "accepted",
      Self::Staged => "staged",
      Self::Preserving => "preserving",
      Self::Restoring => "restoring",
      Self::Verifying => "verifying",
      Self::Succeeded => "succeeded",
      Self::Failed => "failed",
      Self::NeedsRecovery => "needs_recovery",
    }
  }

  pub fn parse(value: &str) -> Option<Self> {
    Some(match value {
      "accepted" => Self::Accepted,
      "staged" => Self::Staged,
      "preserving" => Self::Preserving,
      "restoring" => Self::Restoring,
      "verifying" => Self::Verifying,
      "succeeded" => Self::Succeeded,
      "failed" => Self::Failed,
      "needs_recovery" => Self::NeedsRecovery,
      _ => return None,
    })
  }

  /// Whether the operation no longer decides startup.
  pub const fn is_settled(self) -> bool {
    matches!(self, Self::Succeeded | Self::Failed)
  }

  /// Whether the operation still decides startup: open, or waiting for the
  /// operator's recovery.
  pub const fn is_unresolved(self) -> bool {
    !self.is_settled()
  }
}

impl std::fmt::Display for LedgerStage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// One file of a preserved artifact's manifest: its bare name relative to the
/// data directory, its size and its SHA-256. The manifest is what makes an
/// interrupted quarantine resumable and an unexpected extra file a refusal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManifestEntry {
  pub name: String,
  pub size: u64,
  pub sha256: String,
}

/// One durable restore operation record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOperationRecord {
  pub operation_id: String,
  pub stage: LedgerStage,
  /// The generation the live database had when the restore was accepted.
  pub original_generation: String,
  /// The generation the staged candidate carries and the restore commits.
  pub restored_generation: String,
  pub candidate_filename: Option<String>,
  /// The exact preserved artifact (bare filename) and its identity.
  pub preserved_filename: Option<String>,
  pub preserved_sha256: Option<String>,
  pub preserved_size: Option<u64>,
  /// The quarantine directory (bare filename) an interrupted recovery moves
  /// the current files into, and the file manifest recorded before any move.
  pub quarantine_filename: Option<String>,
  pub manifest: Option<Vec<ManifestEntry>>,
  pub detail: Option<String>,
  pub created_at: String,
  pub updated_at: String,
}

impl RestoreOperationRecord {
  /// A fresh accepted record. `now` is supplied by the caller so tests are
  /// deterministic and the ledger never reads the clock itself.
  pub fn accepted(
    operation_id: String,
    original_generation: String,
    restored_generation: String,
    candidate_filename: Option<String>,
    now: &str,
  ) -> Self {
    Self {
      operation_id,
      stage: LedgerStage::Accepted,
      original_generation,
      restored_generation,
      candidate_filename,
      preserved_filename: None,
      preserved_sha256: None,
      preserved_size: None,
      quarantine_filename: None,
      manifest: None,
      detail: None,
      created_at: now.to_string(),
      updated_at: now.to_string(),
    }
  }
}

/// A read-only snapshot of the control ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlLedgerSnapshot {
  /// Every retained operation, newest first.
  pub operations: Vec<RestoreOperationRecord>,
}

impl ControlLedgerSnapshot {
  /// The newest operation that still decides startup (`accepted` ..
  /// `needs_recovery`). Only this one is ever matched against the live
  /// generation: consecutive restores form a generation chain.
  pub fn newest_unresolved(&self) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.stage.is_unresolved())
  }

  pub fn find(&self, operation_id: &str) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.operation_id == operation_id)
  }

  /// The newest operation recorded as a successful restore.
  pub fn newest_success(&self) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.stage == LedgerStage::Succeeded)
  }

  pub fn has_history(&self) -> bool {
    !self.operations.is_empty()
  }
}

/// What reading the control ledger found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlLedgerRead {
  /// No ledger file: no restore has ever run under this data directory.
  Absent,
  /// A readable ledger of the supported schema version.
  Ready(ControlLedgerSnapshot),
  /// The file is not a complete ledger of this build (empty, partially
  /// initialized, unknown schema version, wrong journal mode). Treated as
  /// failed-closed state: never an empty history.
  Uninitialized(String),
  /// The file exists but cannot be read (corruption, I/O). The database may
  /// still serve, but restores are disabled until it is resolved.
  Unusable(String),
}

/// Why a ledger write failed. The operation must then settle as needing
/// recovery instead of claiming a durable outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerWriteError(pub String);

impl std::fmt::Display for LedgerWriteError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.0)
  }
}

/// Per-ledger write-failure latch, process-wide. A failed history write
/// poisons the ledger for the rest of the process: refusing is the only safe
/// direction, because a later write could overwrite an unresolved record.
static WRITE_FAILURES: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

fn latch_write_failure(path: &Path, detail: &str) {
  let mut guard = WRITE_FAILURES
    .lock()
    .unwrap_or_else(PoisonError::into_inner);
  guard
    .get_or_insert_with(HashMap::new)
    .entry(path.to_path_buf())
    .or_insert_with(|| detail.to_string());
}

fn latched_write_failure(path: &Path) -> Option<String> {
  let guard = WRITE_FAILURES
    .lock()
    .unwrap_or_else(PoisonError::into_inner);
  guard.as_ref().and_then(|map| map.get(path).cloned())
}

/// Shared connection factory: applies and verifies `busy_timeout`, WAL mode,
/// `synchronous = FULL`, and `foreign_keys = ON` in one place.
fn open_control_connection_with_flags(
  path: &Path,
  flags: OpenFlags,
  writable: bool,
  open_context: &str,
) -> Result<Connection, String> {
  let conn =
    Connection::open_with_flags(path, flags).map_err(|err| format!("{open_context}: {err}"))?;
  conn
    .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS as u64))
    .map_err(|err| format!("the restore control ledger busy timeout failed: {err}"))?;
  if !writable {
    conn
      .execute_batch("PRAGMA query_only = ON")
      .map_err(|err| format!("the restore control ledger query_only setting failed: {err}"))?;
  }
  if writable {
    let mode: String = conn
      .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
      .map_err(|err| format!("the restore control ledger cannot enable WAL: {err}"))?;
    if !mode.eq_ignore_ascii_case("wal") {
      return Err(format!(
        "the restore control ledger is not in WAL mode (journal_mode is '{mode}')"
      ));
    }
  } else {
    let mode: String = conn
      .query_row("PRAGMA journal_mode", [], |row| row.get(0))
      .map_err(|err| format!("the restore control ledger journal mode cannot be read: {err}"))?;
    if !mode.eq_ignore_ascii_case("wal") {
      return Err(format!(
        "the restore control ledger is not in WAL mode (journal_mode is '{mode}')"
      ));
    }
  }
  conn
    .execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON")
    .map_err(|err| format!("the restore control ledger settings failed: {err}"))?;
  let synchronous = read_pragma(&conn, "synchronous");
  if synchronous != Some(SYNCHRONOUS_FULL) {
    return Err(format!(
      "the restore control ledger did not take synchronous = FULL (got {synchronous:?})"
    ));
  }
  let foreign_keys = read_pragma(&conn, "foreign_keys");
  if foreign_keys != Some(1) {
    return Err(format!(
      "the restore control ledger did not take foreign_keys = ON (got {foreign_keys:?})"
    ));
  }
  let busy_timeout = read_pragma(&conn, "busy_timeout");
  if busy_timeout != Some(BUSY_TIMEOUT_MS) {
    return Err(format!(
      "the restore control ledger did not take busy_timeout = {BUSY_TIMEOUT_MS} (got {busy_timeout:?})"
    ));
  }
  Ok(conn)
}

/// The one connection factory. Every control-ledger connection goes through
/// it, so WAL + `synchronous = FULL` + `foreign_keys = ON` + `busy_timeout` are
/// applied and verified in one place and never per-call.
///
/// For read-only inspection (`writable == false`), opens an existing WAL file
/// with `SQLITE_OPEN_READ_WRITE` (never `CREATE`) plus `PRAGMA query_only = ON`
/// so SQLite can complete WAL recovery after a hard crash; falls back to
/// `SQLITE_OPEN_READ_ONLY` only if the OS denies write access.
pub fn open_control_connection(path: &Path, writable: bool) -> Result<Connection, String> {
  if writable {
    return open_control_connection_with_flags(
      path,
      OpenFlags::SQLITE_OPEN_READ_WRITE,
      true,
      "the restore control ledger cannot be opened",
    );
  }
  match open_control_connection_with_flags(
    path,
    OpenFlags::SQLITE_OPEN_READ_WRITE,
    false,
    "the restore control ledger cannot be opened",
  ) {
    Ok(conn) => Ok(conn),
    Err(_) => open_control_connection_with_flags(
      path,
      OpenFlags::SQLITE_OPEN_READ_ONLY,
      false,
      "the restore control ledger cannot be opened",
    ),
  }
}

/// The one table. `manifest` is JSON text of [`ManifestEntry`] values; every
/// other column is a scalar already displayed by the status API.
const CREATE_OPERATIONS_TABLE: &str = "\
  CREATE TABLE IF NOT EXISTS restore_operations (\n\
    operation_id TEXT PRIMARY KEY,\n\
    stage TEXT NOT NULL,\n\
    original_generation TEXT NOT NULL,\n\
    restored_generation TEXT NOT NULL,\n\
    candidate_filename TEXT,\n\
    preserved_filename TEXT,\n\
    preserved_sha256 TEXT,\n\
    preserved_size INTEGER,\n\
    quarantine_filename TEXT,\n\
    manifest TEXT,\n\
    detail TEXT,\n\
    created_at TEXT NOT NULL,\n\
    updated_at TEXT NOT NULL\n\
  )";

fn db_error(context: &str, err: rusqlite::Error) -> String {
  format!("{context}: {err}")
}

/// Parses the JSON quarantine manifest stored in the ledger. Malformed JSON
/// fails closed (never silently downgraded to `None`).
fn parse_manifest(raw: Option<String>) -> rusqlite::Result<Option<Vec<ManifestEntry>>> {
  let Some(raw) = raw else {
    return Ok(None);
  };
  serde_json::from_str(&raw).map(Some).map_err(|err| {
    rusqlite::Error::FromSqlConversionFailure(
      9,
      rusqlite::types::Type::Text,
      Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("corrupt quarantine manifest JSON: {err}"),
      )),
    )
  })
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<RestoreOperationRecord> {
  let stage: String = row.get(1)?;
  Ok(RestoreOperationRecord {
    operation_id: row.get(0)?,
    // An unknown stage is a refusal to read the record, never a downgrade:
    // it maps to `needs_recovery`, the fail-closed interpretation.
    stage: LedgerStage::parse(&stage).unwrap_or(LedgerStage::NeedsRecovery),
    original_generation: row.get(2)?,
    restored_generation: row.get(3)?,
    candidate_filename: row.get(4)?,
    preserved_filename: row.get(5)?,
    preserved_sha256: row.get(6)?,
    preserved_size: row.get::<_, Option<i64>>(7)?.map(|size| size as u64),
    quarantine_filename: row.get(8)?,
    manifest: parse_manifest(row.get(9)?)?,
    detail: row.get(10)?,
    created_at: row.get(11)?,
    updated_at: row.get(12)?,
  })
}

const SELECT_COLUMNS: &str = "operation_id, stage, original_generation, restored_generation, \
   candidate_filename, preserved_filename, preserved_sha256, preserved_size, \
   quarantine_filename, manifest, detail, created_at, updated_at";

/// Reads every retained operation, newest first. The caller owns the
/// connection's lifetime.
fn read_operations(conn: &Connection) -> rusqlite::Result<Vec<RestoreOperationRecord>> {
  let sql = format!("SELECT {SELECT_COLUMNS} FROM restore_operations ORDER BY rowid DESC");
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map([], row_to_record)?;
  mapped.collect()
}

/// Verifies that an existing ledger file is a complete ledger of this build's
/// schema version. A zero `user_version` (an empty or foreign file) is refused:
/// it is a partially initialized ledger, never an empty history.
fn verify_ledger(conn: &Connection) -> Result<(), ControlLedgerRead> {
  let version = read_pragma(conn, "user_version").unwrap_or(0);
  if version != RESTORE_CONTROL_SCHEMA_VERSION {
    return Err(ControlLedgerRead::Uninitialized(format!(
      "the restore control ledger has schema version {version}, expected {RESTORE_CONTROL_SCHEMA_VERSION}; refusing to treat it as empty history"
    )));
  }
  let table: Option<String> = conn
    .query_row(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'restore_operations'",
      [],
      |row| row.get(0),
    )
    .optional()
    .map_err(|err| {
      ControlLedgerRead::Unusable(format!(
        "the restore control ledger cannot be inspected: {err}"
      ))
    })?;
  if table.is_none() {
    return Err(ControlLedgerRead::Uninitialized(
      "the restore control ledger has no operation table; refusing to treat it as empty history"
        .to_string(),
    ));
  }
  Ok(())
}

/// Inspects the control ledger read-only. Never creates, never resets.
pub fn inspect_control_ledger(data_dir: &Path) -> ControlLedgerRead {
  if data_dir.as_os_str().is_empty() {
    return ControlLedgerRead::Absent;
  }
  let path = control_ledger_path(data_dir);
  if !path.is_file() {
    return ControlLedgerRead::Absent;
  }
  // An empty file is a partial initialization (row 15); bytes that are not a
  // SQLite database at all are corruption (row 6).
  let length = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
  if length == 0 {
    return ControlLedgerRead::Uninitialized("the restore control ledger is empty".to_string());
  }
  if !has_sqlite_header(&path) {
    return ControlLedgerRead::Unusable(
      "the restore control ledger is not a SQLite database".to_string(),
    );
  }
  let conn = match open_control_connection(&path, false) {
    Ok(conn) => conn,
    // A valid database that cannot take WAL + synchronous is a partial or
    // foreign ledger, not readable history.
    Err(detail) => return ControlLedgerRead::Uninitialized(detail),
  };
  if let Err(fault) = verify_ledger(&conn) {
    return fault;
  }
  match read_operations(&conn) {
    Ok(operations) => ControlLedgerRead::Ready(ControlLedgerSnapshot { operations }),
    Err(err) => {
      ControlLedgerRead::Unusable(format!("the restore control ledger cannot be read: {err}"))
    }
  }
}

/// Whether the file starts with the SQLite header (checked before opening so
/// arbitrary bytes are classified as corruption, not as a partial ledger).
fn has_sqlite_header(path: &Path) -> bool {
  use std::io::Read as _;
  let Ok(mut file) = std::fs::File::open(path) else {
    return false;
  };
  let mut header = [0u8; 16];
  matches!(file.read_exact(&mut header), Ok(()) if header == *crate::features::backup::validation::SQLITE_HEADER)
}

/// The writable ledger handle. Every method opens a short-lived connection
/// through [`open_control_connection`]; nothing keeps a connection or a lock
/// across a restore step.
#[derive(Debug, Clone)]
pub struct ControlLedger {
  path: PathBuf,
}

impl ControlLedger {
  /// Opens an **existing** verified control ledger for writing without
  /// `SQLITE_OPEN_CREATE`. A missing ledger is refused (never silently
  /// recreated as empty history) and a latched write failure refuses every
  /// later use in this process.
  pub fn open_existing(data_dir: &Path) -> Result<Self, String> {
    if data_dir.as_os_str().is_empty() {
      return Err("there is no data directory for the restore control ledger".to_string());
    }
    let path = control_ledger_path(data_dir);
    if let Some(detail) = latched_write_failure(&path) {
      return Err(format!(
        "the restore control ledger is unavailable after an earlier write failure: {detail}"
      ));
    }
    if !path.exists() {
      return Err(
        "the restore control ledger is missing; refusing to recreate an empty history".to_string(),
      );
    }
    let conn = open_control_connection_with_flags(
      &path,
      OpenFlags::SQLITE_OPEN_READ_WRITE,
      true,
      "the restore control ledger cannot be opened",
    )?;
    verify_ledger(&conn).map_err(|fault| match fault {
      ControlLedgerRead::Uninitialized(detail) | ControlLedgerRead::Unusable(detail) => detail,
      _ => "the restore control ledger cannot be used".to_string(),
    })?;
    Ok(Self { path })
  }

  /// Initializes a brand-new control ledger when startup reconciliation has
  /// confirmed no restore evidence exists, or opens an existing verified one.
  pub fn init_new(data_dir: &Path) -> Result<Self, String> {
    Self::open(data_dir)
  }

  /// Opens the ledger for writing, creating it only when the file is truly
  /// absent. An existing unusable ledger is refused - it is never reset - and
  /// a latched write failure refuses every later use in this process.
  pub fn open(data_dir: &Path) -> Result<Self, String> {
    if data_dir.as_os_str().is_empty() {
      return Err("there is no data directory for the restore control ledger".to_string());
    }
    let path = control_ledger_path(data_dir);
    if let Some(detail) = latched_write_failure(&path) {
      return Err(format!(
        "the restore control ledger is unavailable after an earlier write failure: {detail}"
      ));
    }
    let created = !path.exists();
    let (flags, open_context) = if created {
      (
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        "the restore control ledger cannot be created",
      )
    } else {
      (
        OpenFlags::SQLITE_OPEN_READ_WRITE,
        "the restore control ledger cannot be opened",
      )
    };
    let conn = open_control_connection_with_flags(&path, flags, true, open_context)?;
    if created {
      let initialized = (|| -> rusqlite::Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        conn.execute_batch(CREATE_OPERATIONS_TABLE)?;
        conn.pragma_update(None, "user_version", RESTORE_CONTROL_SCHEMA_VERSION)?;
        conn.execute_batch("COMMIT")
      })();
      if let Err(err) = initialized {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(format!(
          "the restore control ledger could not be initialized: {err}"
        ));
      }
    } else {
      verify_ledger(&conn).map_err(|fault| match fault {
        ControlLedgerRead::Uninitialized(detail) | ControlLedgerRead::Unusable(detail) => detail,
        _ => "the restore control ledger cannot be used".to_string(),
      })?;
    }
    Ok(Self { path })
  }

  /// Runs one write on a fresh connection. A failure is latched for the
  /// process before it is returned.
  fn write<T>(
    &self,
    context: &str,
    f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
  ) -> Result<T, LedgerWriteError> {
    if let Some(detail) = latched_write_failure(&self.path) {
      return Err(LedgerWriteError(format!(
        "the restore control ledger is unavailable after an earlier write failure: {detail}"
      )));
    }
    let result = (|| -> Result<T, String> {
      let conn = open_control_connection(&self.path, true)?;
      f(&conn).map_err(|err| db_error(context, err))
    })();
    match result {
      Ok(value) => Ok(value),
      Err(detail) => {
        latch_write_failure(&self.path, &detail);
        Err(LedgerWriteError(detail))
      }
    }
  }

  /// Records a new operation before its 202. A duplicate id is refused by the
  /// primary key.
  pub fn record_accepted(&self, record: &RestoreOperationRecord) -> Result<(), LedgerWriteError> {
    let manifest = record
      .manifest
      .as_ref()
      .map(|entries| {
        serde_json::to_string(entries).map_err(|err| LedgerWriteError(err.to_string()))
      })
      .transpose()?;
    self.write("the restore control record could not be written", |conn| {
      conn.execute(
        "INSERT INTO restore_operations (operation_id, stage, original_generation, \
           restored_generation, candidate_filename, preserved_filename, preserved_sha256, \
           preserved_size, quarantine_filename, manifest, detail, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
          record.operation_id,
          record.stage.as_str(),
          record.original_generation,
          record.restored_generation,
          record.candidate_filename,
          record.preserved_filename,
          record.preserved_sha256,
          record.preserved_size.map(|size| size as i64),
          record.quarantine_filename,
          manifest,
          record.detail,
          record.created_at,
          record.updated_at,
        ],
      )?;
      Ok(())
    })
  }

  /// Moves an operation to a non-terminal stage (or records its detail),
  /// updating only while it has not settled. Fails closed when zero rows are
  /// updated (missing or already-settled operation).
  pub fn update_stage(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
  ) -> Result<bool, LedgerWriteError> {
    self.write("the restore control stage could not be recorded", |conn| {
      let changed = conn.execute(
        "UPDATE restore_operations SET stage = ?2, detail = COALESCE(?3, detail), updated_at = ?4 \
         WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed')",
        params![operation_id, stage.as_str(), detail, now],
      )?;
      if changed == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
      }
      Ok(true)
    })
  }

  /// Records the exact identity of the preserved pre-restore artifact. This is
  /// the durable point before any destructive step: a failure here stops the
  /// restore with the original untouched.
  pub fn record_preservation(
    &self,
    operation_id: &str,
    preserved_filename: &str,
    sha256: &str,
    size: u64,
    now: &str,
  ) -> Result<(), LedgerWriteError> {
    self.write(
      "the preserved database identity could not be recorded",
      |conn| {
        let changed = conn.execute(
          "UPDATE restore_operations SET preserved_filename = ?2, preserved_sha256 = ?3, \
           preserved_size = ?4, updated_at = ?5 \
         WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed')",
          params![operation_id, preserved_filename, sha256, size as i64, now],
        )?;
        if changed == 0 {
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
      },
    )
  }

  /// Records the planned quarantine location and file manifest durably
  /// **before** the first file moves during recovery.
  pub fn record_quarantine(
    &self,
    operation_id: &str,
    quarantine_filename: &str,
    manifest: &[ManifestEntry],
    now: &str,
  ) -> Result<(), LedgerWriteError> {
    let manifest =
      serde_json::to_string(manifest).map_err(|err| LedgerWriteError(err.to_string()))?;
    self.write(
      "the recovery quarantine plan could not be recorded",
      |conn| {
        let changed = conn.execute(
          "UPDATE restore_operations SET quarantine_filename = ?2, manifest = ?3, updated_at = ?4 \
         WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed')",
          params![operation_id, quarantine_filename, manifest, now],
        )?;
        if changed == 0 {
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
      },
    )
  }

  /// Records the terminal stage of an operation that has not reached a
  /// terminal record yet. Only the first terminal record wins; a later one
  /// changes nothing.
  pub fn record_terminal(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
  ) -> Result<bool, LedgerWriteError> {
    self.record_terminal_where(
      operation_id,
      stage,
      detail,
      now,
      "stage NOT IN ('succeeded', 'failed', 'needs_recovery')",
    )
  }

  /// Resolves an operation the reconciliation matrix proved: a
  /// `needs_recovery` record is waiting for exactly this, while a settled record
  /// is never overwritten.
  pub fn resolve_terminal(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
  ) -> Result<bool, LedgerWriteError> {
    self.record_terminal_where(
      operation_id,
      stage,
      detail,
      now,
      "stage NOT IN ('succeeded', 'failed')",
    )
  }

  fn record_terminal_where(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
    condition: &str,
  ) -> Result<bool, LedgerWriteError> {
    if !stage.is_settled() && stage != LedgerStage::NeedsRecovery {
      return Err(LedgerWriteError(format!(
        "'{stage}' is not a terminal restore stage"
      )));
    }
    let sql = format!(
      "UPDATE restore_operations SET stage = ?2, detail = COALESCE(?3, detail), updated_at = ?4 \
       WHERE operation_id = ?1 AND {condition}"
    );
    self.write("the restore outcome could not be recorded", |conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      let outcome = (|| -> rusqlite::Result<bool> {
        let changed = conn.execute(&sql, params![operation_id, stage.as_str(), detail, now])?;
        if changed == 0 {
          // Zero rows affected: allow an idempotent repeat of the exact same
          // terminal stage, but fail closed if the row is missing or holds a
          // conflicting terminal stage.
          let existing_stage: Option<String> = conn
            .query_row(
              "SELECT stage FROM restore_operations WHERE operation_id = ?1",
              params![operation_id],
              |row| row.get(0),
            )
            .optional()?;
          if existing_stage.as_deref() == Some(stage.as_str()) {
            return Ok(false);
          }
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        // Bounded retention in the same transaction: only terminal rows are
        // pruned, newest kept, and the newest `succeeded` row is always exempt
        // so startup generation verification never loses the latest committed
        // generation `R`.
        conn.execute(
          "DELETE FROM restore_operations WHERE stage IN ('succeeded', 'failed') AND \
             operation_id NOT IN (SELECT operation_id FROM restore_operations \
               WHERE stage IN ('succeeded', 'failed') ORDER BY rowid DESC LIMIT ?1) AND \
             operation_id NOT IN (SELECT operation_id FROM restore_operations \
               WHERE stage = 'succeeded' ORDER BY rowid DESC LIMIT 1)",
          params![RESTORE_CONTROL_RETAINED_OPERATIONS as i64],
        )?;
        Ok(true)
      })();
      match outcome {
        Ok(changed) => {
          conn.execute_batch("COMMIT")?;
          Ok(changed)
        }
        Err(err) => {
          let _ = conn.execute_batch("ROLLBACK");
          Err(err)
        }
      }
    })
  }

  /// One operation by id, from disk. Uses a read-write (no-create) connection
  /// so SQLite WAL can recreate `-shm` after the previous writer closed.
  pub fn find(&self, operation_id: &str) -> Result<Option<RestoreOperationRecord>, String> {
    let conn = open_control_connection(&self.path, true)?;
    let sql = format!("SELECT {SELECT_COLUMNS} FROM restore_operations WHERE operation_id = ?1");
    conn
      .query_row(&sql, params![operation_id], row_to_record)
      .optional()
      .map_err(|err| format!("the restore control record cannot be read: {err}"))
  }

  /// The newest unresolved operation, from disk. Uses a read-write (no-create)
  /// connection so SQLite WAL can recreate `-shm` after the previous writer closed.
  pub fn newest_unresolved(&self) -> Result<Option<RestoreOperationRecord>, String> {
    let conn = open_control_connection(&self.path, true)?;
    let sql = format!(
      "SELECT {SELECT_COLUMNS} FROM restore_operations \
       WHERE stage NOT IN ('succeeded', 'failed') ORDER BY rowid DESC LIMIT 1"
    );
    conn
      .query_row(&sql, [], row_to_record)
      .optional()
      .map_err(|err| format!("the restore control record cannot be read: {err}"))
  }

  pub fn path(&self) -> &Path {
    &self.path
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-ledger-{label}-{}", uuid::Uuid::new_v4()));
      std::fs::create_dir_all(&dir).expect("temp dir");
      Self(dir)
    }
    fn path(&self) -> &Path {
      &self.0
    }
  }

  impl Drop for TempDir {
    fn drop(&mut self) {
      let _ = std::fs::remove_dir_all(&self.0);
    }
  }

  fn record(id: &str, stage: LedgerStage) -> RestoreOperationRecord {
    let mut record = RestoreOperationRecord::accepted(
      id.to_string(),
      "baseline".to_string(),
      format!("restored-{id}"),
      Some("rtwiki-backup-daily".to_string()),
      "2026-12-22T00:00:00.000Z",
    );
    record.stage = stage;
    record
  }

  #[test]
  fn a_missing_ledger_is_absent_and_the_first_write_creates_it() {
    let dir = TempDir::new("create");
    assert_eq!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Absent
    );
    let ledger = ControlLedger::open(dir.path()).expect("open creates");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => {
        assert_eq!(snapshot.operations.len(), 1);
        assert_eq!(snapshot.operations[0].operation_id, "op-1");
      }
      other => panic!("expected a ready ledger: {other:?}"),
    }
    // The settings really are applied and verified on every connection.
    let conn = open_control_connection(&control_ledger_path(dir.path()), false).expect("read");
    assert_eq!(read_pragma(&conn, "synchronous"), Some(SYNCHRONOUS_FULL));
  }

  #[test]
  fn a_corrupt_or_empty_ledger_fails_closed_and_is_never_reset() {
    let dir = TempDir::new("corrupt");
    std::fs::write(control_ledger_path(dir.path()), b"not a database").expect("corrupt");
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ));
    assert!(ControlLedger::open(dir.path()).is_err());
    // The file was not replaced by an empty ledger.
    assert_eq!(
      std::fs::read(control_ledger_path(dir.path())).expect("kept"),
      b"not a database"
    );
  }

  #[test]
  fn a_partially_initialized_ledger_is_refused_not_read_as_empty() {
    let dir = TempDir::new("partial");
    // A real SQLite file in WAL mode with the right table but no schema
    // version is what a crashed initialization leaves; it must never count as
    // empty history.
    {
      let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
      conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| {
          row.get::<_, String>(0)
        })
        .expect("wal");
      conn
        .execute_batch(CREATE_OPERATIONS_TABLE)
        .expect("table only");
    }
    let read = inspect_control_ledger(dir.path());
    assert!(
      matches!(read, ControlLedgerRead::Uninitialized(ref detail) if detail.contains("schema version")),
      "{read:?}"
    );
    assert!(ControlLedger::open(dir.path()).is_err());
  }

  #[test]
  fn an_unknown_schema_version_is_refused() {
    let dir = TempDir::new("future");
    {
      let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
      conn
        .execute_batch(&format!(
          "{CREATE_OPERATIONS_TABLE}; PRAGMA user_version = {}",
          RESTORE_CONTROL_SCHEMA_VERSION + 1
        ))
        .expect("future ledger");
    }
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Uninitialized(_)
    ));
  }

  #[test]
  fn only_the_newest_unresolved_operation_decides_and_history_keeps_successes() {
    let dir = TempDir::new("newest");
    let ledger = ControlLedger::open(dir.path()).expect("open");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("op-1");
    ledger
      .record_terminal("op-1", LedgerStage::Succeeded, None, "t1")
      .expect("settle op-1");
    ledger
      .record_accepted(&record("op-2", LedgerStage::Accepted))
      .expect("op-2");
    ledger
      .record_terminal("op-2", LedgerStage::NeedsRecovery, Some("preserved"), "t2")
      .expect("needs recovery");
    ledger
      .record_accepted(&record("op-3", LedgerStage::Accepted))
      .expect("op-3");

    let snapshot = match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => snapshot,
      other => panic!("{other:?}"),
    };
    // op-3 is the newest unresolved, not op-2 (older) and not op-1 (settled).
    assert_eq!(
      snapshot
        .newest_unresolved()
        .map(|op| op.operation_id.as_str()),
      Some("op-3")
    );
    assert_eq!(
      snapshot.newest_success().map(|op| op.operation_id.as_str()),
      Some("op-1")
    );
    // A contradictory terminal write fails closed and never overwrites the first.
    assert!(ledger
      .record_terminal("op-2", LedgerStage::Succeeded, None, "t3")
      .is_err());
    assert_eq!(
      ledger.find("op-2").expect("read").map(|op| op.stage),
      Some(LedgerStage::NeedsRecovery)
    );
  }

  #[test]
  fn retention_prunes_only_terminal_operations() {
    let dir = TempDir::new("retention");
    let ledger = ControlLedger::open(dir.path()).expect("open");
    // One unresolved operation older than a full window of terminal ones.
    ledger
      .record_accepted(&record("unresolved", LedgerStage::Accepted))
      .expect("unresolved");
    for index in 0..(RESTORE_CONTROL_RETAINED_OPERATIONS + 5) {
      let id = format!("op-{index}");
      ledger
        .record_accepted(&record(&id, LedgerStage::Accepted))
        .expect("accepted");
      ledger
        .record_terminal(&id, LedgerStage::Succeeded, None, "t")
        .expect("terminal");
    }
    let snapshot = match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => snapshot,
      other => panic!("{other:?}"),
    };
    assert!(
      snapshot.find("unresolved").is_some(),
      "an unresolved operation is never pruned"
    );
    let terminal = snapshot
      .operations
      .iter()
      .filter(|op| op.stage.is_settled())
      .count();
    assert_eq!(terminal, RESTORE_CONTROL_RETAINED_OPERATIONS);
  }

  #[test]
  fn a_failed_write_latches_the_refusal() {
    let dir = TempDir::new("latch");
    let ledger = ControlLedger::open(dir.path()).expect("open");
    // A duplicate primary key makes the write fail.
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("first");
    let failure = ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect_err("duplicate id fails");
    assert!(
      failure.0.contains("UNIQUE") || failure.0.contains("constraint"),
      "{failure:?}"
    );
    // Latched: even a write that would succeed is refused now.
    let refused = ledger
      .record_accepted(&record("op-2", LedgerStage::Accepted))
      .expect_err("latched");
    assert!(refused.0.contains("earlier write failure"), "{refused:?}");
    // A fresh handle over the same path is refused too: the latch is per ledger.
    assert!(ControlLedger::open(dir.path()).is_err());
  }

  #[test]
  fn the_manifest_round_trips_through_the_one_table() {
    let dir = TempDir::new("manifest");
    let ledger = ControlLedger::open(dir.path()).expect("open");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    let manifest = vec![
      ManifestEntry {
        name: "rtwiki.sqlite".to_string(),
        size: 4096,
        sha256: "aa".to_string(),
      },
      ManifestEntry {
        name: "rtwiki.sqlite-wal".to_string(),
        size: 12,
        sha256: "bb".to_string(),
      },
    ];
    ledger
      .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &manifest, "t")
      .expect("quarantine");
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(operation.manifest, Some(manifest));
    assert_eq!(
      operation.quarantine_filename.as_deref(),
      Some("rtwiki.restore-quarantine-1")
    );
  }

  /// C4: `open_existing` refuses a missing ledger and never creates the file.
  #[test]
  fn c4_open_existing_refuses_missing_ledger_without_creating_it() {
    let dir = TempDir::new("c4-open-existing");
    let err = ControlLedger::open_existing(dir.path()).expect_err("missing ledger must fail");
    assert!(err.contains("missing"), "{err}");
    assert!(
      !control_ledger_path(dir.path()).exists(),
      "open_existing must never create the ledger file"
    );
  }

  /// H2: malformed manifest JSON fails closed instead of silently reading as None.
  #[test]
  fn h2_corrupt_manifest_json_fails_closed() {
    let dir = TempDir::new("h2-corrupt-manifest");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
      .expect("accepted");
    let conn = open_control_connection(&control_ledger_path(dir.path()), true).expect("conn");
    conn
      .execute(
        "UPDATE restore_operations SET manifest = '{not-valid-json' WHERE operation_id = 'op-1'",
        [],
      )
      .expect("corrupt manifest");
    drop(conn);
    assert!(
      matches!(
        inspect_control_ledger(dir.path()),
        ControlLedgerRead::Unusable(_)
      ),
      "corrupt manifest JSON must fail closed as Unusable"
    );
  }

  /// H3: 0-row `update_stage` and `record_terminal` fail closed, while an
  /// idempotent repeat of the exact same terminal stage returns `Ok(false)`.
  #[test]
  fn h3_zero_row_updates_fail_closed_and_idempotent_terminal_repeats_succeed() {
    let dir1 = TempDir::new("h3-missing-stage");
    let ledger1 = ControlLedger::init_new(dir1.path()).expect("init");
    assert!(
      ledger1
        .update_stage("does-not-exist", LedgerStage::Staged, None, "t1")
        .is_err(),
      "0-row update_stage must fail closed"
    );

    let dir2 = TempDir::new("h3-idempotent-terminal");
    let ledger2 = ControlLedger::init_new(dir2.path()).expect("init");
    ledger2
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    assert!(ledger2
      .record_terminal("op-1", LedgerStage::Failed, Some("boom"), "t1")
      .expect("first terminal write"));
    // Exact same terminal stage is idempotent (`Ok(false)`).
    assert!(!ledger2
      .record_terminal("op-1", LedgerStage::Failed, Some("boom"), "t2")
      .expect("idempotent repeat"));
    // Conflicting terminal stage fails closed.
    assert!(
      ledger2
        .record_terminal("op-1", LedgerStage::Succeeded, None, "t3")
        .is_err(),
      "conflicting terminal write must fail closed"
    );
  }

  /// H4: retention pruning never deletes the newest `Succeeded` row even when
  /// more than `RESTORE_CONTROL_RETAINED_OPERATIONS` `Failed` rows follow it.
  #[test]
  fn h4_retention_preserves_newest_succeeded_past_many_failed_rows() {
    let dir = TempDir::new("h4-retain-success");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-success", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .record_terminal("op-success", LedgerStage::Succeeded, None, "t0")
      .expect("succeeded");

    for index in 0..(RESTORE_CONTROL_RETAINED_OPERATIONS + 10) {
      let id = format!("op-fail-{index}");
      ledger
        .record_accepted(&record(&id, LedgerStage::Accepted))
        .expect("accepted");
      ledger
        .record_terminal(&id, LedgerStage::Failed, Some("refused"), "t")
        .expect("failed");
    }

    let snapshot = match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => snapshot,
      other => panic!("expected Ready snapshot: {other:?}"),
    };
    assert_eq!(
      snapshot.newest_success().map(|op| op.operation_id.as_str()),
      Some("op-success"),
      "the newest Succeeded row must survive retention pruning"
    );
  }
}
