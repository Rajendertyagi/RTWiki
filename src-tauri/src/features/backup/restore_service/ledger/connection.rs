use super::types::{ExecutionPhase, LedgerStage, ManifestEntry, RestoreOperationRecord};
use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// direction, because a later write could overwrite an unresolved record.
static WRITE_FAILURES: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

pub(super) fn latch_write_failure(path: &Path, detail: &str) {
  let mut guard = WRITE_FAILURES
    .lock()
    .unwrap_or_else(PoisonError::into_inner);
  guard
    .get_or_insert_with(HashMap::new)
    .entry(path.to_path_buf())
    .or_insert_with(|| detail.to_string());
}

pub(crate) fn latched_write_failure(path: &Path) -> Option<String> {
  let guard = WRITE_FAILURES
    .lock()
    .unwrap_or_else(PoisonError::into_inner);
  guard.as_ref().and_then(|map| map.get(path).cloned())
}

/// Test-only fault injection: latches a ledger write failure for `path`.
#[cfg(test)]
pub(crate) fn latch_write_failure_for_test(path: &Path, detail: &str) {
  latch_write_failure(path, detail);
}

/// Shared connection factory: applies and verifies `busy_timeout`, WAL mode,
/// `synchronous = FULL`, and `foreign_keys = ON` in one place.
pub(super) fn open_control_connection_with_flags(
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

/// Expected SQLite column metadata from `PRAGMA table_info(restore_operations)`
/// (`F5`): validates name, declared type, nullability (`NOT NULL`), and primary
/// key membership (`pk`).
#[derive(Debug, Clone, Copy)]
pub(super) struct ExpectedColumn {
  pub(super) name: &'static str,
  pub(super) col_type: &'static str,
  pub(super) not_null: bool,
  pub(super) pk: i64,
}

const fn col(
  name: &'static str,
  col_type: &'static str,
  not_null: bool,
  pk: i64,
) -> ExpectedColumn {
  ExpectedColumn {
    name,
    col_type,
    not_null,
    pk,
  }
}

/// Complete column metadata of schema version 2, validated before in-place upgrade.
pub(super) const V2_COLUMNS: [ExpectedColumn; 15] = [
  col("operation_id", "TEXT", false, 1),
  col("stage", "TEXT", true, 0),
  col("original_generation", "TEXT", true, 0),
  col("restored_generation", "TEXT", true, 0),
  col("candidate_filename", "TEXT", false, 0),
  col("preserved_filename", "TEXT", false, 0),
  col("preserved_sha256", "TEXT", false, 0),
  col("preserved_size", "INTEGER", false, 0),
  col("quarantine_filename", "TEXT", false, 0),
  col("manifest", "TEXT", false, 0),
  col("detail", "TEXT", false, 0),
  col("created_at", "TEXT", true, 0),
  col("updated_at", "TEXT", true, 0),
  col("phase", "TEXT", true, 0),
  col("recovery_manifest", "TEXT", false, 0),
];

/// Complete column metadata of schema version 3.
pub(super) const V3_COLUMNS: [ExpectedColumn; 16] = [
  col("operation_id", "TEXT", false, 1),
  col("stage", "TEXT", true, 0),
  col("original_generation", "TEXT", true, 0),
  col("restored_generation", "TEXT", true, 0),
  col("candidate_filename", "TEXT", false, 0),
  col("preserved_filename", "TEXT", false, 0),
  col("preserved_sha256", "TEXT", false, 0),
  col("preserved_size", "INTEGER", false, 0),
  col("quarantine_filename", "TEXT", false, 0),
  col("manifest", "TEXT", false, 0),
  col("detail", "TEXT", false, 0),
  col("created_at", "TEXT", true, 0),
  col("updated_at", "TEXT", true, 0),
  col("phase", "TEXT", true, 0),
  col("recovery_manifest", "TEXT", false, 0),
  col("planned_preserved_filename", "TEXT", false, 0),
];

/// The one table. `manifest` is JSON text of [`ManifestEntry`] values; every
/// other column is a scalar already displayed by the status API.
pub(super) const CREATE_OPERATIONS_TABLE: &str = "\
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
    updated_at TEXT NOT NULL,\n\
    phase TEXT NOT NULL,\n\
    recovery_manifest TEXT,\n\
    planned_preserved_filename TEXT\n\
  )";

/// Verifies that `restore_operations` matches the complete expected SQLite
/// schema metadata: exact column set, declared types, `NOT NULL` constraints,
/// and `PRIMARY KEY` definition (`F5`).
pub(super) fn validate_schema_columns(
  conn: &Connection,
  expected: &[ExpectedColumn],
) -> Result<(), String> {
  let mut stmt = conn
    .prepare("PRAGMA table_info(restore_operations)")
    .map_err(|err| format!("the restore control ledger schema cannot be inspected: {err}"))?;
  let actual: Vec<(String, String, bool, i64)> = stmt
    .query_map([], |row| {
      Ok((
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
        row.get::<_, i64>(3)? != 0,
        row.get::<_, i64>(5)?,
      ))
    })
    .map_err(|err| format!("the restore control ledger schema cannot be read: {err}"))?
    .collect::<rusqlite::Result<Vec<_>>>()
    .map_err(|err| format!("the restore control ledger schema cannot be decoded: {err}"))?;
  if actual.len() != expected.len() {
    let actual_names: Vec<&str> = actual.iter().map(|(name, ..)| name.as_str()).collect();
    let expected_names: Vec<&str> = expected.iter().map(|c| c.name).collect();
    return Err(format!(
      "the restore control ledger schema columns {:?} do not match expected {:?}",
      actual_names, expected_names
    ));
  }
  for spec in expected {
    let Some((_, col_type, not_null, pk)) = actual.iter().find(|(name, ..)| name == spec.name)
    else {
      return Err(format!(
        "the restore control ledger schema is missing required column '{}'",
        spec.name
      ));
    };
    if !col_type.eq_ignore_ascii_case(spec.col_type) {
      return Err(format!(
        "the restore control ledger column '{}' has type '{}', expected '{}'",
        spec.name, col_type, spec.col_type
      ));
    }
    if *not_null != spec.not_null {
      return Err(format!(
        "the restore control ledger column '{}' has notnull={}, expected {}",
        spec.name, not_null, spec.not_null
      ));
    }
    if *pk != spec.pk {
      return Err(format!(
        "the restore control ledger column '{}' has pk={}, expected {}",
        spec.name, pk, spec.pk
      ));
    }
  }
  Ok(())
}

pub(super) fn db_error(context: &str, err: rusqlite::Error) -> String {
  format!("{context}: {err}")
}

/// Parses the JSON quarantine manifest stored in the ledger. Malformed JSON
/// fails closed (never silently downgraded to `None`).
pub(super) fn parse_manifest(raw: Option<String>) -> rusqlite::Result<Option<Vec<ManifestEntry>>> {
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

pub(super) fn invalid_row(detail: String) -> rusqlite::Error {
  rusqlite::Error::FromSqlConversionFailure(
    0,
    rusqlite::types::Type::Text,
    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, detail)),
  )
}

fn row_to_record_with_planned(
  row: &rusqlite::Row<'_>,
  planned_preserved_filename: Option<String>,
) -> rusqlite::Result<RestoreOperationRecord> {
  let stage: String = row.get(1)?;
  // An unknown stage or phase is a refusal to read the record, never a
  // downgrade: the history cannot be trusted if a row does not use this
  // build's vocabulary.
  let stage = LedgerStage::parse(&stage)
    .ok_or_else(|| invalid_row(format!("unknown restore stage '{stage}'")))?;
  let phase: String = row.get(13)?;
  let phase = ExecutionPhase::parse(&phase)
    .ok_or_else(|| invalid_row(format!("unknown restore phase '{phase}'")))?;
  let preserved_size: Option<i64> = row.get(7)?;
  let preserved_size = preserved_size
    .map(|size| {
      u64::try_from(size).map_err(|_| invalid_row(format!("a preserved size is negative ({size})")))
    })
    .transpose()?;
  Ok(RestoreOperationRecord {
    operation_id: row.get(0)?,
    stage,
    original_generation: row.get(2)?,
    restored_generation: row.get(3)?,
    candidate_filename: row.get(4)?,
    planned_preserved_filename,
    preserved_filename: row.get(5)?,
    preserved_sha256: row.get(6)?,
    preserved_size,
    quarantine_filename: row.get(8)?,
    manifest: parse_manifest(row.get(9)?)?,
    detail: row.get(10)?,
    created_at: row.get(11)?,
    updated_at: row.get(12)?,
    phase,
    recovery_manifest: parse_manifest(row.get(14)?)?,
  })
}

pub(super) fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<RestoreOperationRecord> {
  let planned: Option<String> = row.get(15)?;
  row_to_record_with_planned(row, planned)
}

fn row_to_record_v2(row: &rusqlite::Row<'_>) -> rusqlite::Result<RestoreOperationRecord> {
  row_to_record_with_planned(row, None)
}

pub(super) const SELECT_COLUMNS_V2: &str =
  "operation_id, stage, original_generation, restored_generation, \
   candidate_filename, preserved_filename, preserved_sha256, preserved_size, \
   quarantine_filename, manifest, detail, created_at, updated_at, phase, recovery_manifest";

pub(super) const SELECT_COLUMNS: &str =
  "operation_id, stage, original_generation, restored_generation, \
   candidate_filename, preserved_filename, preserved_sha256, preserved_size, \
   quarantine_filename, manifest, detail, created_at, updated_at, phase, recovery_manifest, \
   planned_preserved_filename";

/// Reads every retained v3 operation, newest first.
pub(super) fn read_operations(conn: &Connection) -> rusqlite::Result<Vec<RestoreOperationRecord>> {
  let sql = format!("SELECT {SELECT_COLUMNS} FROM restore_operations ORDER BY rowid DESC");
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map([], row_to_record)?;
  mapped.collect()
}

/// Reads every retained v2 operation (before migration or read-only inspection),
/// newest first.
pub(super) fn read_operations_v2(
  conn: &Connection,
) -> rusqlite::Result<Vec<RestoreOperationRecord>> {
  let sql = format!("SELECT {SELECT_COLUMNS_V2} FROM restore_operations ORDER BY rowid DESC");
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map([], row_to_record_v2)?;
  mapped.collect()
}

/// Whether the file starts with the SQLite header (checked before opening so
/// arbitrary bytes are classified as corruption, not as a partial ledger).
pub(super) fn has_sqlite_header(path: &Path) -> bool {
  use std::io::Read as _;
  let Ok(mut file) = std::fs::File::open(path) else {
    return false;
  };
  let mut header = [0u8; 16];
  matches!(file.read_exact(&mut header), Ok(()) if header == *crate::features::backup::validation::SQLITE_HEADER)
}

/// The SQL predicate that freezes an operation in exceptional recovery: while
/// the phase is `recovering` (and therefore a recovery manifest is recorded,
/// per the read contract), only the recovery writers may change it and
/// `resolve_terminal` is its only exit. Every ordinary writer carries it.
pub(super) const NOT_IN_RECOVERY: &str = "phase != 'recovering' AND recovery_manifest IS NULL";
