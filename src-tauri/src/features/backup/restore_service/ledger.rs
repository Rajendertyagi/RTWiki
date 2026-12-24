//! The restore control ledger (ADR-061, plan §3.4/§7.5).
//!
//! One minimal SQLite database in `data/` holds restore operation state and
//! history: a single operation table, short-lived connections and no
//! long-running worker. It replaces the two JSON records (`restore-journal.json`
//! and `restore-operations.json`) and is what the native restore path uses; it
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
//! absent history ([`ControlLedgerRead::Absent`]); it is created only by an
//! explicit initialization ([`ControlLedger::init_new`] or
//! [`ControlLedger::open`]), never by a reader or by admission -
//! [`ControlLedger::open_existing`] refuses a missing ledger.

use crate::core::config::{
  RESTORE_CONTROL_FILENAME, RESTORE_CONTROL_RETAINED_OPERATIONS, RESTORE_CONTROL_SCHEMA_VERSION,
};
use crate::core::db::pragmas::{read_pragma, BUSY_TIMEOUT_MS, SYNCHRONOUS_FULL};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::{HashMap, HashSet};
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

/// The last durable execution phase of one restore operation, kept in its own
/// column because a terminal write overwrites `stage` with the outcome. Every
/// stage update refreshes it; terminal writes never do.
///
/// It answers one question at startup: did the operation ever reach a
/// destructive step? A failure before [`Self::Preserving`] leaves the original
/// database untouched, so a provably intact original can be settled instead of
/// demanding a recovery artifact that was never recorded. Taking the
/// pre-restore snapshot is not destructive - it reads the live database and
/// writes a new file - so the phase only becomes `Preserving` once that
/// snapshot's exact identity is durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionPhase {
  Accepted,
  Staged,
  Preserving,
  Restoring,
  Verifying,
  /// Exceptional recovery: the destination is being rebuilt from the exact
  /// recorded snapshot. Distinct from [`Self::Restoring`], which is the normal
  /// restore copy.
  Recovering,
}

impl ExecutionPhase {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Accepted => "accepted",
      Self::Staged => "staged",
      Self::Preserving => "preserving",
      Self::Restoring => "restoring",
      Self::Verifying => "verifying",
      Self::Recovering => "recovering",
    }
  }

  pub fn parse(value: &str) -> Option<Self> {
    Some(match value {
      "accepted" => Self::Accepted,
      "staged" => Self::Staged,
      "preserving" => Self::Preserving,
      "restoring" => Self::Restoring,
      "verifying" => Self::Verifying,
      "recovering" => Self::Recovering,
      _ => return None,
    })
  }

  /// The execution phase a stage update records, if it is an execution stage.
  /// Terminal stages and `needs_recovery` are outcomes, not phases.
  pub fn from_stage(stage: LedgerStage) -> Option<Self> {
    Some(match stage {
      LedgerStage::Accepted => Self::Accepted,
      LedgerStage::Staged => Self::Staged,
      LedgerStage::Preserving => Self::Preserving,
      LedgerStage::Restoring => Self::Restoring,
      LedgerStage::Verifying => Self::Verifying,
      LedgerStage::Succeeded | LedgerStage::Failed | LedgerStage::NeedsRecovery => return None,
    })
  }

  /// Whether the operation had not yet started changing files: the original
  /// database is still exactly as it was.
  pub const fn is_pre_destructive(self) -> bool {
    matches!(self, Self::Accepted | Self::Staged)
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
  /// The last execution phase before the current stage. Refreshed by every
  /// stage update and never overwritten by a terminal write, so a settled
  /// operation still records how far it got.
  pub phase: ExecutionPhase,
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
  /// Live-path files preserved into the quarantine's `live-path`
  /// subdirectory during exceptional recovery. They are never deleted.
  pub recovery_manifest: Option<Vec<ManifestEntry>>,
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
      phase: ExecutionPhase::Accepted,
      original_generation,
      restored_generation,
      candidate_filename,
      preserved_filename: None,
      preserved_sha256: None,
      preserved_size: None,
      quarantine_filename: None,
      manifest: None,
      recovery_manifest: None,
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
    updated_at TEXT NOT NULL,\n\
    phase TEXT NOT NULL,\n\
    recovery_manifest TEXT\n\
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

fn invalid_row(detail: String) -> rusqlite::Error {
  rusqlite::Error::FromSqlConversionFailure(
    0,
    rusqlite::types::Type::Text,
    Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, detail)),
  )
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<RestoreOperationRecord> {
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

const SELECT_COLUMNS: &str = "operation_id, stage, original_generation, restored_generation, \
   candidate_filename, preserved_filename, preserved_sha256, preserved_size, \
   quarantine_filename, manifest, detail, created_at, updated_at, phase, recovery_manifest";

/// Reads every retained operation, newest first. The caller owns the
/// connection's lifetime.
fn read_operations(conn: &Connection) -> rusqlite::Result<Vec<RestoreOperationRecord>> {
  let sql = format!("SELECT {SELECT_COLUMNS} FROM restore_operations ORDER BY rowid DESC");
  let mut stmt = conn.prepare(&sql)?;
  let mapped = stmt.query_map([], row_to_record)?;
  mapped.collect()
}

/// The ordered progress of an execution stage. A row's phase can never be
/// ahead of the stage it is stored with; a terminal stage has no rank.
fn stage_rank(stage: LedgerStage) -> Option<u8> {
  match stage {
    LedgerStage::Accepted => Some(0),
    LedgerStage::Staged => Some(1),
    LedgerStage::Preserving => Some(2),
    LedgerStage::Restoring => Some(3),
    LedgerStage::Verifying => Some(4),
    LedgerStage::Succeeded | LedgerStage::Failed | LedgerStage::NeedsRecovery => None,
  }
}

fn phase_rank(phase: ExecutionPhase) -> Option<u8> {
  match phase {
    ExecutionPhase::Accepted => Some(0),
    ExecutionPhase::Staged => Some(1),
    ExecutionPhase::Preserving => Some(2),
    ExecutionPhase::Restoring => Some(3),
    ExecutionPhase::Verifying => Some(4),
    ExecutionPhase::Recovering => None,
  }
}

fn is_sha256_hex(value: &str) -> bool {
  value.len() == 64
    && value
      .bytes()
      .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The one bare-name contract, shared by the control ledger and the backup
/// candidate resolver: a name that can be joined to a directory without ever
/// leaving it. The manifest, preserved, quarantine and candidate names are all
/// of this shape.
///
/// Refused:
/// - empty, `.`, `..` and every `..`-prefixed name, so a joined path never
///   reads as a parent traversal;
/// - any path separator (`/`, `\`);
/// - any colon, which covers an NTFS alternate data stream (`name:stream`)
///   and a Windows drive prefix (`C:name`) on every platform, not only where
///   the path parser recognises the prefix;
/// - anything that is not exactly one normal path component (a rooted path or
///   a Windows prefix such as `\\?\` or `C:\`).
pub(crate) fn is_bare_name(value: &str) -> bool {
  if value.is_empty() || value == "." || value == ".." {
    return false;
  }
  if value.contains(['/', '\\', ':']) {
    return false;
  }
  let mut components = Path::new(value).components();
  matches!(components.next(), Some(std::path::Component::Normal(_))) && components.next().is_none()
}

fn validate_manifest(label: &str, entries: &[ManifestEntry]) -> Result<(), String> {
  let mut names = HashSet::new();
  for entry in entries {
    if !is_bare_name(&entry.name) {
      return Err(format!(
        "the {label} records a name that is not a bare file name"
      ));
    }
    if !is_sha256_hex(&entry.sha256) {
      return Err(format!(
        "the {label} records {} without a valid SHA-256",
        entry.name
      ));
    }
    if !names.insert(entry.name.as_str()) {
      return Err(format!("the {label} records {} more than once", entry.name));
    }
  }
  Ok(())
}

/// The one operation contract: the row's contents and the transition they
/// describe. A violation means the history cannot be trusted, so it is
/// treated exactly like an unreadable ledger (fail closed, never reset).
///
/// Vocabulary and legal transitions:
/// - the stage and the phase are known values;
/// - while the stage is an execution stage the phase is exactly that stage
///   (every stage update writes both), or `recovering` with a recovery
///   manifest;
/// - a terminal stage keeps whatever phase it reached: `succeeded` requires
///   the copy to have committed (`restoring` or later), while `failed` and
///   `needs_recovery` may be pre-destructive (a close/reopen failure before
///   anything moved);
/// - the preserved identity is all-or-none and only exists from the
///   `preserving` phase onward;
/// - a quarantine plan is all-or-none, restores from a preserved identity,
///   and both manifests are well formed;
/// - `recovering` and a recovery manifest exist together;
/// - an active `restoring`/`verifying` record has the preserved identity the
///   copy starts from, and a recovery manifest has both that identity and the
///   quarantine plan it records into;
/// - a successful outcome has a preserved identity and a restored
///   generation distinct from the original.
///
/// Terminality itself is enforced by the write predicates: a settled row can
/// never move again, and `needs_recovery` can only be resolved to a settled
/// outcome.
fn validate_operation(operation: &RestoreOperationRecord) -> Result<(), String> {
  if operation.operation_id.is_empty() {
    return Err("the operation id is empty".to_string());
  }
  if operation.created_at.is_empty() || operation.updated_at.is_empty() {
    return Err("the record has no timestamp".to_string());
  }
  if operation.original_generation.is_empty() {
    return Err("the record has no original generation".to_string());
  }
  if operation.restored_generation.is_empty() {
    return Err("the record has no restored generation".to_string());
  }
  if operation.restored_generation == operation.original_generation {
    return Err("the record's original and restored generations are the same".to_string());
  }
  if let Some(candidate) = &operation.candidate_filename {
    if !is_bare_name(candidate) {
      return Err("the candidate name is not a bare file name".to_string());
    }
  }

  let preserved_fields = [
    operation.preserved_filename.is_some(),
    operation.preserved_sha256.is_some(),
    operation.preserved_size.is_some(),
  ];
  let preserved = preserved_fields[0];
  if preserved_fields.iter().any(|present| *present != preserved) {
    return Err("the preserved database identity is incomplete".to_string());
  }
  if preserved {
    let filename = operation.preserved_filename.as_deref().unwrap_or_default();
    if !is_bare_name(filename) {
      return Err("the preserved name is not a bare file name".to_string());
    }
    let sha256 = operation.preserved_sha256.as_deref().unwrap_or_default();
    if !is_sha256_hex(sha256) {
      return Err("the preserved identity has no valid SHA-256".to_string());
    }
    if matches!(
      operation.phase,
      ExecutionPhase::Accepted | ExecutionPhase::Staged
    ) {
      return Err(format!(
        "a preserved database identity exists at the pre-destructive phase '{}'",
        operation.phase.as_str()
      ));
    }
  }

  match (&operation.quarantine_filename, &operation.manifest) {
    (None, None) => {}
    (Some(name), Some(manifest)) => {
      if !is_bare_name(name) {
        return Err("the quarantine name is not a bare file name".to_string());
      }
      if !preserved {
        return Err(
          "a quarantine plan exists without the preserved database identity it restores"
            .to_string(),
        );
      }
      validate_manifest("quarantine manifest", manifest)?;
    }
    _ => return Err("the quarantine plan is half recorded (name or manifest missing)".to_string()),
  }
  if let Some(manifest) = &operation.recovery_manifest {
    validate_manifest("recovery manifest", manifest)?;
  }
  if (operation.phase == ExecutionPhase::Recovering) != operation.recovery_manifest.is_some() {
    return Err("the recovery phase and its manifest are not recorded together".to_string());
  }

  if operation.stage == LedgerStage::Succeeded && !preserved {
    // The success invariant: a restore is only successful after the copy
    // committed, and the copy only starts once the preserved database
    // identity is durable. A success without it is a history that cannot be
    // recovered from and is refused like any other malformed row.
    return Err("a successful operation has no preserved database identity".to_string());
  }
  if matches!(
    operation.stage,
    LedgerStage::Restoring | LedgerStage::Verifying
  ) && !preserved
  {
    // The same invariant for an active record: the writer's stage predicate
    // only lets the copy/verify stages be reached once the preserved identity
    // is durable, so a row that carries one of them without it was not written
    // by this build's pipeline and cannot be recovered from.
    return Err(format!(
      "the active operation at '{}' has no preserved database identity",
      operation.stage
    ));
  }
  if operation.recovery_manifest.is_some() {
    // Recovery rebuilds the destination from the preserved snapshot and
    // records the live-path files into the quarantine, so both must already
    // be recorded - the writer enforces the same prerequisites.
    if !preserved {
      return Err(
        "a recovery manifest exists without the preserved database identity it restores"
          .to_string(),
      );
    }
    if operation.quarantine_filename.is_none() {
      return Err(
        "a recovery manifest exists without the quarantine plan it records into".to_string(),
      );
    }
  }

  match stage_rank(operation.stage) {
    Some(rank) => {
      if operation.phase != ExecutionPhase::Recovering && phase_rank(operation.phase) != Some(rank)
      {
        return Err(format!(
          "the record is at stage '{}' but its last phase is '{}'",
          operation.stage,
          operation.phase.as_str()
        ));
      }
    }
    None => {
      if operation.stage == LedgerStage::Succeeded {
        // The copy is only declared successful after it committed; an
        // earlier phase means the record contradicts its own outcome.
        let committed = phase_rank(operation.phase).is_some_and(|rank| rank >= 3)
          || operation.phase == ExecutionPhase::Recovering;
        if !committed {
          return Err(format!(
            "the record succeeded at the earlier phase '{}'",
            operation.phase.as_str()
          ));
        }
      }
    }
  }
  Ok(())
}

/// Validates every retained operation, not merely that each row can be read.
/// Cross-row order is deliberately not constrained: several operations may
/// stay unresolved across crashes, and only the newest one decides startup.
fn validate_history(snapshot: &ControlLedgerSnapshot) -> Result<(), String> {
  for operation in &snapshot.operations {
    validate_operation(operation)
      .map_err(|detail| format!("operation {}: {detail}", operation.operation_id))?;
  }
  Ok(())
}

/// Verifies that an existing ledger file is a complete ledger of this build's
/// schema version, and that every retained operation is usable. This is the
/// one validation contract: [`inspect_control_ledger`] and
/// [`ControlLedger::open_existing`] both run it, so admission can never accept
/// a history that startup reported as unreadable. A zero `user_version` (an
/// empty or foreign file) is refused: it is a partially initialized ledger,
/// never an empty history.
fn verify_ledger(conn: &Connection) -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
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
  let operations = read_operations(conn).map_err(|err| {
    ControlLedgerRead::Unusable(format!("the restore control ledger cannot be read: {err}"))
  })?;
  let snapshot = ControlLedgerSnapshot { operations };
  validate_history(&snapshot).map_err(|detail| {
    ControlLedgerRead::Unusable(format!(
      "the restore control ledger history is not usable: {detail}"
    ))
  })?;
  Ok(snapshot)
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
  match verify_ledger(&conn) {
    Ok(snapshot) => ControlLedgerRead::Ready(snapshot),
    Err(fault) => fault,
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

/// The SQL predicate that freezes an operation in exceptional recovery: while
/// the phase is `recovering` (and therefore a recovery manifest is recorded,
/// per the read contract), only the recovery writers may change it and
/// `resolve_terminal` is its only exit. Every ordinary writer carries it.
const NOT_IN_RECOVERY: &str = "phase != 'recovering' AND recovery_manifest IS NULL";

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
  /// primary key, and a record the read contract would refuse is never
  /// written: an accepted row that `open_existing` cannot read back can never
  /// be settled, which would disable restores permanently after a restart.
  pub fn record_accepted(&self, record: &RestoreOperationRecord) -> Result<(), LedgerWriteError> {
    validate_operation(record).map_err(|detail| {
      LedgerWriteError(format!(
        "the restore control record is not usable: {detail}"
      ))
    })?;
    let manifest = record
      .manifest
      .as_ref()
      .map(|entries| {
        serde_json::to_string(entries).map_err(|err| LedgerWriteError(err.to_string()))
      })
      .transpose()?;
    let recovery_manifest = record
      .recovery_manifest
      .as_ref()
      .map(|entries| {
        serde_json::to_string(entries).map_err(|err| LedgerWriteError(err.to_string()))
      })
      .transpose()?;
    self.write("the restore control record could not be written", |conn| {
      conn.execute(
        "INSERT INTO restore_operations (operation_id, stage, original_generation, \
           restored_generation, candidate_filename, preserved_filename, preserved_sha256, \
           preserved_size, quarantine_filename, manifest, detail, created_at, updated_at, \
           phase, recovery_manifest) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
          record.phase.as_str(),
          recovery_manifest,
        ],
      )?;
      Ok(())
    })
  }

  /// Moves an operation to a non-terminal stage (or records its detail),
  /// updating only while it has not reached a terminal stage. Every execution
  /// stage also refreshes the durable phase, which terminal writes never
  /// overwrite. `needs_recovery` is terminal for execution: only
  /// [`resolve_terminal`](Self::resolve_terminal) may settle it.
  ///
  /// The progression is enforced here, not by the caller: a stage only moves
  /// forward (a same-stage call refreshes its detail), never backward and
  /// never onto a terminal value, and reaching the copy/verify stages requires
  /// the durable preserved identity that recovery restores from. A row in the
  /// exceptional-recovery phase (or carrying a recovery manifest) is never
  /// touched: its phase and manifest are written together by
  /// [`record_recovery`](Self::record_recovery), and `resolve_terminal` is its
  /// only exit. Fails closed when zero rows are updated (missing,
  /// already-settled, needing recovery, in recovery or an illegal transition).
  pub fn update_stage(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
  ) -> Result<bool, LedgerWriteError> {
    if ExecutionPhase::from_stage(stage).is_none() {
      return Err(LedgerWriteError(format!(
        "'{stage}' is not an execution stage; it is written by the terminal record"
      )));
    }
    self.write("the restore control stage could not be recorded", |conn| {
      let sql = format!(
        "UPDATE restore_operations SET stage = ?2, phase = ?2, detail = COALESCE(?3, detail), \
           updated_at = ?4 \
         WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed', 'needs_recovery') \
           AND (CASE stage WHEN 'accepted' THEN 0 WHEN 'staged' THEN 1 WHEN 'preserving' THEN 2 \
                WHEN 'restoring' THEN 3 WHEN 'verifying' THEN 4 ELSE 99 END) \
               <= (CASE ?2 WHEN 'accepted' THEN 0 WHEN 'staged' THEN 1 WHEN 'preserving' THEN 2 \
                WHEN 'restoring' THEN 3 WHEN 'verifying' THEN 4 ELSE -1 END) \
           AND (?2 NOT IN ('restoring', 'verifying') OR preserved_sha256 IS NOT NULL) \
           AND {NOT_IN_RECOVERY}"
      );
      let changed = conn.execute(&sql, params![operation_id, stage.as_str(), detail, now])?;
      if changed == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
      }
      Ok(true)
    })
  }

  /// Records the exact identity of the preserved pre-restore artifact and, in
  /// the same statement, moves the durable record to the `preserving` phase.
  /// This is the durable point before any destructive step: taking the snapshot
  /// only reads the live database and writes a new file, so until the identity
  /// is recorded a failure leaves the original untouched and settleable.
  /// A failure here stops the restore with the original untouched. A row in
  /// exceptional recovery is frozen: its preserved identity is what recovery
  /// restores from and is never replaced.
  pub fn record_preservation(
    &self,
    operation_id: &str,
    preserved_filename: &str,
    sha256: &str,
    size: u64,
    now: &str,
  ) -> Result<(), LedgerWriteError> {
    if !is_bare_name(preserved_filename) {
      return Err(LedgerWriteError(
        "the preserved name is not a bare file name".to_string(),
      ));
    }
    if !is_sha256_hex(sha256) {
      return Err(LedgerWriteError(
        "the preserved identity has no valid SHA-256".to_string(),
      ));
    }
    self.write(
      "the preserved database identity could not be recorded",
      |conn| {
        let sql = format!(
          "UPDATE restore_operations SET preserved_filename = ?2, preserved_sha256 = ?3, \
             preserved_size = ?4, stage = 'preserving', phase = 'preserving', updated_at = ?5 \
           WHERE operation_id = ?1 AND stage IN ('accepted', 'staged', 'preserving') \
             AND {NOT_IN_RECOVERY}"
        );
        let changed = conn.execute(
          &sql,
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
  /// **before** the first file moves during recovery. The plan restores the
  /// preserved database, so a row without that recorded identity is refused.
  /// Once exceptional recovery has recorded its manifest against this plan it
  /// is frozen: replacing it would orphan the recovery record.
  pub fn record_quarantine(
    &self,
    operation_id: &str,
    quarantine_filename: &str,
    manifest: &[ManifestEntry],
    now: &str,
  ) -> Result<(), LedgerWriteError> {
    if !is_bare_name(quarantine_filename) {
      return Err(LedgerWriteError(
        "the quarantine name is not a bare file name".to_string(),
      ));
    }
    validate_manifest("quarantine manifest", manifest).map_err(LedgerWriteError)?;
    let manifest =
      serde_json::to_string(manifest).map_err(|err| LedgerWriteError(err.to_string()))?;
    self.write(
      "the recovery quarantine plan could not be recorded",
      |conn| {
        let sql = format!(
          "UPDATE restore_operations SET quarantine_filename = ?2, manifest = ?3, updated_at = ?4 \
         WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed') \
           AND preserved_sha256 IS NOT NULL AND {NOT_IN_RECOVERY}"
        );
        let changed = conn.execute(
          &sql,
          params![operation_id, quarantine_filename, manifest, now],
        )?;
        if changed == 0 {
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
      },
    )
  }

  /// Records the exceptional-recovery phase and merges the live-path files
  /// already moved into the quarantine's `live-path` subdirectory into the
  /// durable recovery manifest, in one transaction. The phase is distinct from
  /// `restoring` (the normal restore copy) and terminal writes never overwrite
  /// it. Returns the merged manifest.
  ///
  /// Recovery restores the preserved snapshot and records into an existing
  /// quarantine, so a row without either durable prerequisite is refused -
  /// the read contract refuses the same row.
  pub fn record_recovery(
    &self,
    operation_id: &str,
    entries: &[ManifestEntry],
    now: &str,
  ) -> Result<Vec<ManifestEntry>, LedgerWriteError> {
    // The same validator the read contract applies to a stored recovery
    // manifest: an entry the reader would reject is refused before anything
    // is written, so a write can never make the history unreadable.
    validate_manifest("recovery manifest", entries).map_err(LedgerWriteError)?;
    let entries = entries.to_vec();
    self.write("the recovery phase could not be recorded", move |conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      let outcome = (|| -> rusqlite::Result<Vec<ManifestEntry>> {
        let raw: Option<String> = conn.query_row(
          "SELECT recovery_manifest FROM restore_operations \
           WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed')",
          params![operation_id],
          |row| row.get(0),
        )?;
        let mut merged: Vec<ManifestEntry> = match raw {
          Some(raw) => serde_json::from_str(&raw).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
              0,
              rusqlite::types::Type::Text,
              Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("corrupt recovery manifest JSON: {err}"),
              )),
            )
          })?,
          None => Vec::new(),
        };
        for entry in entries {
          match merged.iter().find(|existing| existing.name == entry.name) {
            Some(existing) if existing == &entry => {}
            Some(existing) => {
              return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(
                std::io::Error::new(
                  std::io::ErrorKind::InvalidData,
                  format!(
                    "the preserved live-path file {} was recorded with a different identity",
                    existing.name
                  ),
                ),
              )))
            }
            None => merged.push(entry),
          }
        }
        // The merged result goes through the same validator: an entry already
        // stored (or a duplicate it would create) can never survive a merge
        // that the reader would refuse.
        validate_manifest("recovery manifest", &merged).map_err(|detail| {
          rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            detail,
          )))
        })?;
        let manifest = serde_json::to_string(&merged).map_err(|err| {
          rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("the recovery manifest cannot be encoded: {err}"),
          )))
        })?;
        let changed = conn.execute(
          "UPDATE restore_operations SET phase = ?4, recovery_manifest = ?2, updated_at = ?3 \
           WHERE operation_id = ?1 AND stage NOT IN ('succeeded', 'failed') \
             AND preserved_filename IS NOT NULL AND preserved_sha256 IS NOT NULL \
             AND preserved_size IS NOT NULL \
             AND quarantine_filename IS NOT NULL AND manifest IS NOT NULL",
          params![
            operation_id,
            manifest,
            now,
            ExecutionPhase::Recovering.as_str()
          ],
        )?;
        if changed == 0 {
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(merged)
      })();
      match outcome {
        Ok(merged) => {
          conn.execute_batch("COMMIT")?;
          Ok(merged)
        }
        Err(err) => {
          let _ = conn.execute_batch("ROLLBACK");
          Err(err)
        }
      }
    })
  }

  /// Records the terminal stage of an operation that has not reached a
  /// terminal record yet. Only the first terminal record wins; a later one
  /// changes nothing. An operation frozen in exceptional recovery is refused:
  /// [`resolve_terminal`](Self::resolve_terminal) is its only exit.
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
      &format!("stage NOT IN ('succeeded', 'failed', 'needs_recovery') AND {NOT_IN_RECOVERY}"),
    )
  }

  /// Atomically records a terminal stage or adopts an already-persisted
  /// immutable terminal record inside one `BEGIN IMMEDIATE` transaction.
  ///
  /// Enforces the authoritative-settlement rule centrally: if `operation_id`
  /// already holds any terminal stage (`succeeded`, `failed`, or
  /// `needs_recovery`), commits without rewriting or tripping the ledger
  /// write-failure latch and returns `Ok(Some(existing))`. Otherwise writes
  /// the new terminal record and returns `Ok(None)`.
  pub fn record_or_adopt_terminal(
    &self,
    operation_id: &str,
    stage: LedgerStage,
    detail: Option<&str>,
    now: &str,
  ) -> Result<Option<RestoreOperationRecord>, LedgerWriteError> {
    if !stage.is_settled() && stage != LedgerStage::NeedsRecovery {
      return Err(LedgerWriteError(format!(
        "'{stage}' is not a terminal restore stage"
      )));
    }
    let condition =
      format!("stage NOT IN ('succeeded', 'failed', 'needs_recovery') AND {NOT_IN_RECOVERY}");
    let evidence = if stage == LedgerStage::Succeeded {
      " AND preserved_filename IS NOT NULL AND preserved_sha256 IS NOT NULL \
       AND preserved_size IS NOT NULL \
       AND phase IN ('restoring', 'verifying', 'recovering')"
    } else {
      ""
    };
    let select_sql =
      format!("SELECT {SELECT_COLUMNS} FROM restore_operations WHERE operation_id = ?1");
    let update_sql = format!(
      "UPDATE restore_operations SET stage = ?2, detail = COALESCE(?3, detail), updated_at = ?4 \
       WHERE operation_id = ?1 AND {condition}{evidence}"
    );
    self.write("the restore outcome could not be recorded", |conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      let outcome = (|| -> rusqlite::Result<Option<RestoreOperationRecord>> {
        if let Some(existing) = conn
          .query_row(&select_sql, params![operation_id], row_to_record)
          .optional()?
        {
          if existing.stage.is_settled() || existing.stage == LedgerStage::NeedsRecovery {
            return Ok(Some(existing));
          }
        }
        let changed = conn.execute(
          &update_sql,
          params![operation_id, stage.as_str(), detail, now],
        )?;
        if changed == 0 {
          return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        conn.execute(
          "DELETE FROM restore_operations WHERE stage IN ('succeeded', 'failed') AND \
             operation_id NOT IN (SELECT operation_id FROM restore_operations \
               WHERE stage IN ('succeeded', 'failed') ORDER BY rowid DESC LIMIT ?1) AND \
             operation_id NOT IN (SELECT operation_id FROM restore_operations \
               WHERE stage = 'succeeded' ORDER BY rowid DESC LIMIT 1)",
          params![RESTORE_CONTROL_RETAINED_OPERATIONS as i64],
        )?;
        Ok(None)
      })();
      match outcome {
        Ok(existing) => {
          conn.execute_batch("COMMIT")?;
          Ok(existing)
        }
        Err(err) => {
          let _ = conn.execute_batch("ROLLBACK");
          Err(err)
        }
      }
    })
  }

  /// Resolves an operation the reconciliation matrix proved: a
  /// `needs_recovery` record is waiting for exactly this, while a settled record
  /// is never overwritten. It is also the only exit for an operation frozen in
  /// exceptional recovery.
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
    // The success invariant is part of the write predicate, not only of the
    // read contract: a success without the preserved identity, or before the
    // copy could have committed, could never be read back - and a row that
    // cannot be read disables the whole history.
    let evidence = if stage == LedgerStage::Succeeded {
      " AND preserved_filename IS NOT NULL AND preserved_sha256 IS NOT NULL \
       AND preserved_size IS NOT NULL \
       AND phase IN ('restoring', 'verifying', 'recovering')"
    } else {
      ""
    };
    let sql = format!(
      "UPDATE restore_operations SET stage = ?2, detail = COALESCE(?3, detail), updated_at = ?4 \
       WHERE operation_id = ?1 AND {condition}{evidence}"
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
  use crate::core::config::DATABASE_FILENAME;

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
    // A terminal success is only legal once the copy committed and the
    // preserved identity was recorded; these fixtures are about history
    // bookkeeping, so give them that legal shape.
    if stage == LedgerStage::Succeeded {
      record.phase = ExecutionPhase::Verifying;
      record.preserved_filename = Some("rtwiki.pre-restore-fixture.sqlite".to_string());
      record.preserved_sha256 = Some("a".repeat(64));
      record.preserved_size = Some(1);
    }
    record
  }

  /// The durable preservation a restore records before it may copy.
  fn preserve(ledger: &ControlLedger, id: &str) {
    ledger
      .record_preservation(
        id,
        "rtwiki.pre-restore-fixture.sqlite",
        &"a".repeat(64),
        1,
        "t",
      )
      .expect("preserved identity");
  }

  /// An operation that reached the copy stage and then failed: the state
  /// exceptional recovery starts from, with the preserved identity durable.
  fn needing_recovery(ledger: &ControlLedger, id: &str) {
    ledger
      .record_accepted(&record(id, LedgerStage::Accepted))
      .expect("accepted");
    preserve(ledger, id);
    ledger
      .update_stage(id, LedgerStage::Restoring, None, "t0")
      .expect("restoring");
    ledger
      .record_terminal(id, LedgerStage::NeedsRecovery, Some("copy failed"), "t0")
      .expect("needs recovery");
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
    preserve(&ledger, "op-1");
    ledger
      .update_stage("op-1", LedgerStage::Verifying, None, "t0")
      .expect("op-1 reached the committed copy");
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
      preserve(&ledger, &id);
      ledger
        .update_stage(&id, LedgerStage::Verifying, None, "t")
        .expect("committed copy");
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

  /// A record the read contract would refuse is never persisted: an accepted
  /// row with a path as its candidate could never be settled, which would
  /// disable restores permanently after a restart.
  #[test]
  fn record_accepted_refuses_a_contract_violating_record() {
    let dir = TempDir::new("record-contract");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    let mut malformed = record("op-1", LedgerStage::Accepted);
    malformed.candidate_filename = Some("backups\\rtwiki-backup-daily".to_string());
    let err = ledger
      .record_accepted(&malformed)
      .expect_err("a candidate that is a path is refused");
    assert!(err.0.contains("bare file name"), "{err:?}");
    // Nothing was written, and the refusal did not latch the ledger.
    match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => {
        assert!(!snapshot.has_history(), "no row for a refused record")
      }
      other => panic!("expected the empty ready ledger: {other:?}"),
    }
    ledger
      .record_accepted(&record("op-2", LedgerStage::Accepted))
      .expect("the ledger still accepts a valid record");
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
        sha256: "aa".repeat(32),
      },
      ManifestEntry {
        name: "rtwiki.sqlite-wal".to_string(),
        size: 12,
        sha256: "bb".repeat(32),
      },
    ];
    // A quarantine plan restores the preserved database, so its identity is
    // recorded first - the ledger refuses a plan without it.
    preserve(&ledger, "op-1");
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

  /// R2: a terminal write never overwrites the durable execution phase, so
  /// the last stage an operation reached survives settlement.
  #[test]
  fn r2_terminal_writes_keep_the_last_execution_phase() {
    let dir = TempDir::new("r2-phase");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .update_stage("op-1", LedgerStage::Staged, None, "t1")
      .expect("staged");
    assert!(ledger
      .record_terminal(
        "op-1",
        LedgerStage::NeedsRecovery,
        Some("close failed"),
        "t2"
      )
      .expect("terminal"));
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(operation.stage, LedgerStage::NeedsRecovery);
    assert_eq!(
      operation.phase,
      ExecutionPhase::Staged,
      "the terminal write must not overwrite the phase"
    );
  }

  /// R6: the exceptional-recovery phase and its preserved-file manifest are
  /// durable, merge across resumes, and survive the terminal settlement.
  #[test]
  fn r6_recovery_phase_manifest_merges_and_survives_settlement() {
    let dir = TempDir::new("r6-phase");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    needing_recovery(&ledger, "op-1");
    ledger
      .record_quarantine(
        "op-1",
        "rtwiki.restore-quarantine-1",
        &[ManifestEntry {
          name: DATABASE_FILENAME.to_string(),
          size: 5,
          sha256: "dd".repeat(32),
        }],
        "t0",
      )
      .expect("quarantine plan");
    let first = ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 1,
      sha256: "aa".repeat(32),
    };
    assert_eq!(
      ledger
        .record_recovery("op-1", std::slice::from_ref(&first), "t1")
        .expect("first recovery record"),
      vec![first.clone()]
    );
    let second = ManifestEntry {
      name: format!("{DATABASE_FILENAME}-wal"),
      size: 2,
      sha256: "bb".repeat(32),
    };
    let merged = ledger
      .record_recovery("op-1", std::slice::from_ref(&second), "t2")
      .expect("merged recovery record");
    assert_eq!(merged, vec![first.clone(), second.clone()]);
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(operation.phase, ExecutionPhase::Recovering);
    assert_eq!(operation.recovery_manifest, Some(merged));

    // Terminal settlement keeps the recovery phase.
    assert!(ledger
      .resolve_terminal("op-1", LedgerStage::Failed, None, "t3")
      .expect("terminal"));
    assert_eq!(
      ledger.find("op-1").expect("read").expect("present").phase,
      ExecutionPhase::Recovering
    );

    // A conflicting identity for an already recorded name is refused.
    let other = TempDir::new("r6-conflict");
    let other_ledger = ControlLedger::init_new(other.path()).expect("init");
    needing_recovery(&other_ledger, "op-2");
    other_ledger
      .record_quarantine("op-2", "rtwiki.restore-quarantine-2", &[], "t0")
      .expect("quarantine plan");
    other_ledger
      .record_recovery("op-2", std::slice::from_ref(&first), "t1")
      .expect("recorded");
    let conflicting = ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 9,
      sha256: "cc".repeat(32),
    };
    assert!(
      other_ledger
        .record_recovery("op-2", std::slice::from_ref(&conflicting), "t2")
        .is_err(),
      "a different identity for the same recorded name must be refused"
    );
  }

  /// The recovery manifest is written through the same validator the read
  /// contract applies: an entry with a non-bare name or an invalid hash is
  /// refused before anything is written, so it can never become a row the
  /// reader rejects.
  #[test]
  fn recovery_manifest_entries_are_validated_before_they_are_written() {
    let dir = TempDir::new("recovery-validation");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    needing_recovery(&ledger, "op-1");
    ledger
      .record_quarantine(
        "op-1",
        "rtwiki.restore-quarantine-1",
        &[ManifestEntry {
          name: DATABASE_FILENAME.to_string(),
          size: 2,
          sha256: "bb".repeat(32),
        }],
        "t0",
      )
      .expect("quarantine plan");
    for (label, entry) in [
      (
        "a name that escapes the directory",
        ManifestEntry {
          name: "..\\rtwiki.sqlite".to_string(),
          size: 1,
          sha256: "aa".repeat(32),
        },
      ),
      (
        "a drive-prefixed name",
        ManifestEntry {
          name: "C:rtwiki.sqlite".to_string(),
          size: 1,
          sha256: "aa".repeat(32),
        },
      ),
      (
        "an invalid SHA-256",
        ManifestEntry {
          name: DATABASE_FILENAME.to_string(),
          size: 1,
          sha256: "not-a-hash".to_string(),
        },
      ),
    ] {
      let err = ledger
        .record_recovery("op-1", std::slice::from_ref(&entry), "t1")
        .expect_err(label);
      assert!(err.0.contains("recovery manifest"), "{label}: {err:?}");
      // Nothing became an unreadable row: the history still validates and the
      // refused entry was never merged.
      match inspect_control_ledger(dir.path()) {
        ControlLedgerRead::Ready(snapshot) => {
          assert_eq!(
            snapshot.find("op-1").expect("record").recovery_manifest,
            None,
            "{label}: the refused entry must not be recorded"
          );
        }
        other => panic!("{label}: a refused write must not corrupt the ledger: {other:?}"),
      }
      // The refusal is not a write failure: the ledger is not latched.
      assert!(ledger.find("op-1").is_ok(), "{label}: still readable");
    }
    // A valid entry still records on the same ledger.
    let valid = ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 3,
      sha256: "cc".repeat(32),
    };
    assert_eq!(
      ledger
        .record_recovery("op-1", std::slice::from_ref(&valid), "t2")
        .expect("a valid entry still records"),
      vec![valid]
    );
  }

  /// A row in the recovery phase carries the manifest the reader pairs with
  /// it. An ordinary stage update must never overwrite that phase, because the
  /// row would keep a recovery manifest without its phase and become
  /// unreadable history; `resolve_terminal` is its only exit.
  #[test]
  fn an_ordinary_stage_update_never_touches_a_recovery_row() {
    let dir = TempDir::new("recovery-stage");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    // A non-terminal row with the preserved identity and quarantine plan that
    // recovery records into.
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    preserve(&ledger, "op-1");
    ledger
      .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &[], "t0")
      .expect("quarantine plan");
    let entry = ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 1,
      sha256: "aa".repeat(32),
    };
    ledger
      .record_recovery("op-1", std::slice::from_ref(&entry), "t1")
      .expect("recovery recorded");
    assert!(
      ledger
        .update_stage("op-1", LedgerStage::Restoring, None, "t2")
        .is_err(),
      "an ordinary stage update must not touch a recovery row"
    );
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(
      operation.stage,
      LedgerStage::Preserving,
      "the stage is unchanged"
    );
    assert_eq!(operation.phase, ExecutionPhase::Recovering);
    assert_eq!(operation.recovery_manifest, Some(vec![entry.clone()]));
    assert!(
      matches!(
        inspect_control_ledger(dir.path()),
        ControlLedgerRead::Ready(_)
      ),
      "the row is still consistent for the reader"
    );

    // The exit: on a fresh history (the refused update latched the first one)
    // the terminal resolution settles the recovery row.
    let other = TempDir::new("recovery-stage-exit");
    let resolved = ControlLedger::init_new(other.path()).expect("init");
    resolved
      .record_accepted(&record("op-2", LedgerStage::Accepted))
      .expect("accepted");
    preserve(&resolved, "op-2");
    resolved
      .record_quarantine("op-2", "rtwiki.restore-quarantine-2", &[], "t0")
      .expect("quarantine plan");
    resolved
      .record_recovery("op-2", std::slice::from_ref(&entry), "t1")
      .expect("recovery recorded");
    assert!(resolved
      .resolve_terminal("op-2", LedgerStage::Failed, None, "t2")
      .expect("the terminal resolution is the only exit"));
    assert_eq!(
      resolved.find("op-2").expect("read").expect("present").stage,
      LedgerStage::Failed
    );
  }

  /// An operation frozen in exceptional recovery at stage `preserving`:
  /// exactly the row an ordinary writer must never mutate. Returns the recorded
  /// recovery manifest entry.
  fn recovering_row(ledger: &ControlLedger, id: &str) -> ManifestEntry {
    ledger
      .record_accepted(&record(id, LedgerStage::Accepted))
      .expect("accepted");
    preserve(ledger, id);
    ledger
      .record_quarantine(id, "rtwiki.restore-quarantine-1", &[], "t0")
      .expect("quarantine plan");
    let entry = ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 1,
      sha256: "aa".repeat(32),
    };
    ledger
      .record_recovery(id, std::slice::from_ref(&entry), "t1")
      .expect("recovery recorded");
    entry
  }

  /// The preservation writer is frozen out of a recovery row: it must never
  /// overwrite the phase (`recovering` -> `preserving`) while the recovery
  /// manifest stays, which is exactly the row the reader refuses.
  #[test]
  fn record_preservation_never_touches_a_recovery_row() {
    let dir = TempDir::new("recovery-preservation");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    let entry = recovering_row(&ledger, "op-1");
    let refused = ledger
      .record_preservation(
        "op-1",
        "rtwiki.pre-restore-other.sqlite",
        &"b".repeat(64),
        2,
        "t2",
      )
      .expect_err("a recovery row is frozen");
    assert!(
      refused.0.contains("no rows") || refused.0.contains("no row"),
      "{refused:?}"
    );
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(
      operation.stage,
      LedgerStage::Preserving,
      "the stage is kept"
    );
    assert_eq!(
      operation.phase,
      ExecutionPhase::Recovering,
      "the recovery phase is never overwritten"
    );
    assert_eq!(
      operation.preserved_filename.as_deref(),
      Some("rtwiki.pre-restore-fixture.sqlite"),
      "the identity recovery restores from is never replaced"
    );
    let expected_sha = "a".repeat(64);
    assert_eq!(
      operation.preserved_sha256.as_deref(),
      Some(expected_sha.as_str())
    );
    assert_eq!(operation.preserved_size, Some(1));
    assert_eq!(operation.recovery_manifest, Some(vec![entry]));
    assert!(
      matches!(
        inspect_control_ledger(dir.path()),
        ControlLedgerRead::Ready(_)
      ),
      "the row must stay readable"
    );
  }

  /// The quarantine writer is frozen out of a recovery row: it must never
  /// replace the plan the recovery manifest was recorded against.
  #[test]
  fn record_quarantine_never_replaces_a_recovery_rows_plan() {
    let dir = TempDir::new("recovery-quarantine");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    let entry = recovering_row(&ledger, "op-1");
    let replacement = vec![ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 9,
      sha256: "cc".repeat(32),
    }];
    let refused = ledger
      .record_quarantine("op-1", "rtwiki.restore-quarantine-2", &replacement, "t2")
      .expect_err("a recovery row is frozen");
    assert!(
      refused.0.contains("no rows") || refused.0.contains("no row"),
      "{refused:?}"
    );
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(
      operation.quarantine_filename.as_deref(),
      Some("rtwiki.restore-quarantine-1"),
      "the recorded quarantine is never replaced"
    );
    assert_eq!(operation.manifest, Some(Vec::new()));
    assert_eq!(operation.recovery_manifest, Some(vec![entry]));
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Ready(_)
    ));
  }

  /// The ordinary terminal writer is frozen out of a recovery row:
  /// `resolve_terminal` is its only exit.
  #[test]
  fn record_terminal_never_settles_a_recovery_row() {
    let dir = TempDir::new("recovery-terminal");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    let entry = recovering_row(&ledger, "op-1");
    let refused = ledger
      .record_terminal(
        "op-1",
        LedgerStage::Failed,
        Some("ordinary settlement"),
        "t2",
      )
      .expect_err("only resolve_terminal exits a recovery row");
    assert!(
      refused.0.contains("no rows") || refused.0.contains("no row"),
      "{refused:?}"
    );
    let operation = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(
      operation.stage,
      LedgerStage::Preserving,
      "it stays unresolved"
    );
    assert_eq!(operation.phase, ExecutionPhase::Recovering);
    assert_eq!(operation.recovery_manifest, Some(vec![entry]));
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Ready(_)
    ));

    // The documented exit still settles a recovery row.
    let other = TempDir::new("recovery-terminal-exit");
    let resolved = ControlLedger::init_new(other.path()).expect("init");
    recovering_row(&resolved, "op-2");
    assert!(resolved
      .resolve_terminal("op-2", LedgerStage::Failed, None, "t2")
      .expect("resolve_terminal exits the frozen row"));
  }

  /// The one bare-name contract, shared with the candidate resolver: every
  /// shape that could escape the directory it is joined to is refused, and
  /// ordinary file names are accepted.
  #[test]
  fn the_bare_name_contract_refuses_every_escaping_shape() {
    for refused in [
      "",
      ".",
      "..",
      "../rtwiki.sqlite",
      "..\\rtwiki.sqlite",
      "backups/rtwiki.sqlite",
      "backups\\rtwiki.sqlite",
      "/etc/passwd",
      "rtwiki.sqlite:stream",
      "C:",
      "C:rtwiki.sqlite",
      "C:\\rtwiki.sqlite",
      "\\\\server\\share\\rtwiki.sqlite",
    ] {
      assert!(!is_bare_name(refused), "{refused:?} must be refused");
    }
    for accepted in [
      // Only the exact `..` component escapes its parent; `..foo` is one
      // ordinary file name.
      "..foo",
      "rtwiki.sqlite",
      "rtwiki.sqlite-wal",
      "rtwiki-backup-daily",
      "rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
      "rtwiki.restore-quarantine-0123456789abcdef",
      "notes.txt",
    ] {
      assert!(is_bare_name(accepted), "{accepted:?} must be accepted");
    }
  }

  /// The copy/verify stages carry the preserved identity on both sides of the
  /// contract: the writer cannot reach them without it, and the reader refuses
  /// an active row that was injected without it.
  #[test]
  fn an_active_restoring_or_verifying_record_without_preservation_is_refused_on_read_and_write() {
    for stage in [LedgerStage::Restoring, LedgerStage::Verifying] {
      // Write side: neither a direct record nor a stage update can write it.
      let write_dir = TempDir::new(&format!("active-write-{stage}"));
      let write_ledger = ControlLedger::init_new(write_dir.path()).expect("init");
      let mut malformed = record("op-malformed", stage);
      malformed.phase = ExecutionPhase::from_stage(stage).expect("an execution stage");
      assert!(
        write_ledger.record_accepted(&malformed).is_err(),
        "a {stage} record without the preserved identity must not be written"
      );
      write_ledger
        .record_accepted(&record("op-1", LedgerStage::Accepted))
        .expect("accepted");
      assert!(
        write_ledger
          .update_stage("op-1", stage, None, "t1")
          .is_err(),
        "{stage} must not be reached without the preserved identity"
      );

      // Read side: the same row written directly is unusable history.
      let read_dir = TempDir::new(&format!("active-read-{stage}"));
      let read_ledger = ControlLedger::init_new(read_dir.path()).expect("init");
      read_ledger
        .record_accepted(&record("op-1", LedgerStage::Accepted))
        .expect("accepted");
      corrupt_row(
        read_dir.path(),
        &format!(
          "UPDATE restore_operations SET stage = '{stage}', phase = '{stage}' \
           WHERE operation_id = 'op-1'"
        ),
      );
      assert!(
        matches!(
          inspect_control_ledger(read_dir.path()),
          ControlLedgerRead::Unusable(_)
        ),
        "{stage} without the preserved identity must be refused on read"
      );
      assert!(
        ControlLedger::open_existing(read_dir.path()).is_err(),
        "admission must refuse the same history"
      );
    }
  }

  /// Recovery restores the preserved snapshot and records into the
  /// quarantine: both are prerequisites of the write, and the reader refuses a
  /// row that carries a recovery manifest without them.
  #[test]
  fn a_recovery_without_its_preservation_or_quarantine_is_refused_on_read_and_write() {
    let entries = vec![ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 1,
      sha256: "aa".repeat(32),
    }];
    let quarantine = vec![ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 2,
      sha256: "bb".repeat(32),
    }];

    // Write side: no preserved identity.
    let no_preserved = TempDir::new("recovery-write-no-preserved");
    let ledger = ControlLedger::init_new(no_preserved.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
      .expect("accepted");
    assert!(
      ledger.record_recovery("op-1", &entries, "t1").is_err(),
      "recovery without the preserved identity must be refused"
    );

    // Write side: preserved identity, but no quarantine plan.
    let no_quarantine = TempDir::new("recovery-write-no-quarantine");
    let ledger = ControlLedger::init_new(no_quarantine.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    preserve(&ledger, "op-1");
    assert!(
      ledger.record_recovery("op-1", &entries, "t1").is_err(),
      "recovery without the quarantine plan must be refused"
    );

    // Read side: a recovery manifest without the preserved identity.
    let read_no_preserved = TempDir::new("recovery-read-no-preserved");
    let ledger = ControlLedger::init_new(read_no_preserved.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
      .expect("accepted");
    corrupt_row(
      read_no_preserved.path(),
      "UPDATE restore_operations SET phase = 'recovering', recovery_manifest = '[]' \
       WHERE operation_id = 'op-1'",
    );
    assert!(
      matches!(
        inspect_control_ledger(read_no_preserved.path()),
        ControlLedgerRead::Unusable(_)
      ),
      "a recovery manifest without the preserved identity must be refused on read"
    );

    // Read side: preserved identity, recovery manifest, but no quarantine.
    let read_no_quarantine = TempDir::new("recovery-read-no-quarantine");
    let ledger = ControlLedger::init_new(read_no_quarantine.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    preserve(&ledger, "op-1");
    corrupt_row(
      read_no_quarantine.path(),
      "UPDATE restore_operations SET phase = 'recovering', recovery_manifest = '[]' \
       WHERE operation_id = 'op-1'",
    );
    assert!(
      matches!(
        inspect_control_ledger(read_no_quarantine.path()),
        ControlLedgerRead::Unusable(_)
      ),
      "a recovery manifest without the quarantine plan must be refused on read"
    );

    // A fully recorded recovery history is readable and admitted.
    let valid = TempDir::new("recovery-valid");
    let ledger = ControlLedger::init_new(valid.path()).expect("init");
    needing_recovery(&ledger, "op-1");
    ledger
      .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &quarantine, "t1")
      .expect("quarantine plan");
    let merged = ledger
      .record_recovery("op-1", &entries, "t2")
      .expect("recovery");
    assert_eq!(merged, entries);
    match inspect_control_ledger(valid.path()) {
      ControlLedgerRead::Ready(snapshot) => {
        let operation = snapshot.find("op-1").expect("record");
        assert_eq!(operation.phase, ExecutionPhase::Recovering);
        assert_eq!(operation.recovery_manifest.as_ref(), Some(&entries));
      }
      other => panic!("a valid recovery history must be usable: {other:?}"),
    }
    ControlLedger::open_existing(valid.path()).expect("admission accepts the recovery history");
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
    preserve(&ledger, "op-success");
    ledger
      .update_stage("op-success", LedgerStage::Verifying, None, "t0")
      .expect("committed copy");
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

  fn corrupt_row(dir: &Path, sql: &str) {
    let conn = open_control_connection(&control_ledger_path(dir), true).expect("connection");
    conn.execute_batch(sql).expect("the row is corrupted");
  }

  /// R3: a ledger that followed the real transition sequence is usable, and
  /// the same contract accepts it at admission.
  #[test]
  fn r3_a_valid_history_passes_validation() {
    let dir = TempDir::new("r3-valid");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .update_stage("op-1", LedgerStage::Staged, None, "t1")
      .expect("staged");
    ledger
      .update_stage("op-1", LedgerStage::Preserving, None, "t2")
      .expect("preserving");
    ledger
      .record_preservation(
        "op-1",
        "rtwiki.pre-restore-x.sqlite",
        &"a".repeat(64),
        10,
        "t3",
      )
      .expect("preserved");
    ledger
      .update_stage("op-1", LedgerStage::Restoring, None, "t4")
      .expect("restoring");
    ledger
      .update_stage("op-1", LedgerStage::Verifying, None, "t5")
      .expect("verifying");
    ledger
      .record_terminal("op-1", LedgerStage::Succeeded, None, "t6")
      .expect("succeeded");
    match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => assert_eq!(snapshot.operations.len(), 1),
      other => panic!("a valid history must be usable: {other:?}"),
    }
    ControlLedger::open_existing(dir.path()).expect("admission accepts a valid history");
  }

  /// R3: a terminal row whose phase contradicts its outcome makes the whole
  /// history unusable, and admission refuses exactly like inspection does.
  #[test]
  fn r3_a_malformed_terminal_row_is_unusable_and_refuses_admission() {
    let dir = TempDir::new("r3-terminal");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    // `succeeded` while the last phase is still `accepted`: an illegal
    // transition, because the copy never committed.
    corrupt_row(
      dir.path(),
      "UPDATE restore_operations SET stage = 'succeeded' WHERE operation_id = 'op-1'",
    );
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ));
    assert!(
      ControlLedger::open_existing(dir.path()).is_err(),
      "admission must refuse the same history startup reported"
    );
  }

  /// R3: `succeeded` without a restored generation is not a complete outcome.
  #[test]
  fn r3_a_succeeded_row_without_a_restored_generation_is_unusable() {
    let dir = TempDir::new("r3-no-restored");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    corrupt_row(
      dir.path(),
      "UPDATE restore_operations SET stage = 'succeeded', phase = 'verifying', \
       restored_generation = '' WHERE operation_id = 'op-1'",
    );
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ));
    assert!(ControlLedger::open_existing(dir.path()).is_err());
  }

  /// R3: the phase may never be behind the stage the row records.
  #[test]
  fn r3_a_phase_behind_the_stage_is_unusable() {
    let dir = TempDir::new("r3-phase");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    corrupt_row(
      dir.path(),
      "UPDATE restore_operations SET stage = 'verifying' WHERE operation_id = 'op-1'",
    );
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ));
    assert!(ControlLedger::open_existing(dir.path()).is_err());
  }

  /// R3: `needs_recovery` is terminal for execution. It can only be resolved
  /// to a settled outcome, never moved back to an execution stage.
  #[test]
  fn r3_needs_recovery_never_moves_back_to_an_execution_stage() {
    let dir = TempDir::new("r3-terminal-forever");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .record_terminal("op-1", LedgerStage::NeedsRecovery, Some("closed"), "t1")
      .expect("needs recovery");
    assert!(
      ledger
        .update_stage("op-1", LedgerStage::Staged, None, "t2")
        .is_err(),
      "a terminal stage must never move back"
    );

    // The failed write latches this ledger, so the legal exit is checked on
    // a fresh history.
    let other = TempDir::new("r3-terminal-resolve");
    let resolved = ControlLedger::init_new(other.path()).expect("init");
    resolved
      .record_accepted(&record("op-2", LedgerStage::Accepted))
      .expect("accepted");
    resolved
      .record_terminal("op-2", LedgerStage::NeedsRecovery, Some("closed"), "t1")
      .expect("needs recovery");
    assert!(resolved
      .resolve_terminal("op-2", LedgerStage::Failed, Some("resolved"), "t3")
      .expect("the operator resolution is the only exit"));
    assert_eq!(
      resolved.find("op-2").expect("read").expect("present").stage,
      LedgerStage::Failed
    );
  }

  /// The progression is enforced by the ledger, not by its callers: a stage
  /// never moves backward.
  #[test]
  fn a_backward_stage_transition_is_refused() {
    let dir = TempDir::new("backward");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .update_stage("op-1", LedgerStage::Staged, None, "t1")
      .expect("staged");
    ledger
      .update_stage("op-1", LedgerStage::Preserving, None, "t2")
      .expect("preserving");
    let err = ledger
      .update_stage("op-1", LedgerStage::Staged, None, "t3")
      .expect_err("a stage never moves backward");
    assert!(
      err.0.contains("no rows") || err.0.contains("no row"),
      "{err:?}"
    );
    assert_eq!(
      ledger.find("op-1").expect("read").expect("present").stage,
      LedgerStage::Preserving,
      "the refused transition changed nothing"
    );
  }

  /// A transition that would skip the evidence recovery depends on is refused:
  /// the copy and verify stages require the durable preserved identity.
  #[test]
  fn a_stage_transition_without_its_required_evidence_is_refused() {
    let dir = TempDir::new("skip-evidence");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    assert!(
      ledger
        .update_stage("op-1", LedgerStage::Verifying, None, "t1")
        .is_err(),
      "the verify stage cannot be reached without the preserved identity"
    );
    assert_eq!(
      ledger.find("op-1").expect("read").expect("present").stage,
      LedgerStage::Accepted
    );
  }

  /// A terminal stage is written only by the terminal record, never by a
  /// stage update.
  #[test]
  fn a_stage_update_cannot_write_a_terminal_stage() {
    let dir = TempDir::new("terminal-via-stage");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    for stage in [
      LedgerStage::Succeeded,
      LedgerStage::Failed,
      LedgerStage::NeedsRecovery,
    ] {
      assert!(
        ledger.update_stage("op-1", stage, None, "t1").is_err(),
        "{stage} is written by the terminal record"
      );
    }
  }

  /// The success invariant holds on both sides: a success without a preserved
  /// identity is refused at write time, and the same row injected directly is
  /// refused at read time (never a silently accepted history).
  #[test]
  fn a_success_without_preservation_is_refused_on_write_and_read() {
    let dir = TempDir::new("success-no-preservation");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .update_stage("op-1", LedgerStage::Preserving, None, "t1")
      .expect("preserving");
    let err = ledger
      .record_terminal("op-1", LedgerStage::Succeeded, None, "t2")
      .expect_err("a success without the preserved identity is not writable");
    assert!(
      err.0.contains("no rows") || err.0.contains("no row"),
      "{err:?}"
    );
    // The read contract refuses the same row even if it is written directly.
    corrupt_row(
      dir.path(),
      "UPDATE restore_operations SET stage = 'succeeded', phase = 'verifying' \
       WHERE operation_id = 'op-1'",
    );
    assert!(matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ));
  }

  /// A success cannot be recorded before the copy could have committed, even
  /// with a preserved identity: the phase is the evidence of that step.
  #[test]
  fn a_success_before_the_copy_committed_is_refused_on_write() {
    let dir = TempDir::new("success-too-early");
    let ledger = ControlLedger::init_new(dir.path()).expect("init");
    ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    preserve(&ledger, "op-1");
    let err = ledger
      .record_terminal("op-1", LedgerStage::Succeeded, None, "t2")
      .expect_err("the copy never committed");
    assert!(
      err.0.contains("no rows") || err.0.contains("no row"),
      "{err:?}"
    );
  }
}
