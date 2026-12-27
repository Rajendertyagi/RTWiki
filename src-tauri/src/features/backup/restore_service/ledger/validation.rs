use super::super::types::is_valid_pre_restore_filename;
use super::connection::{
  has_sqlite_header, open_control_connection, read_operations, read_operations_v2,
  validate_schema_columns, V2_COLUMNS, V3_COLUMNS,
};
use super::control_ledger_path;
use super::types::{
  ControlLedgerRead, ControlLedgerSnapshot, ExecutionPhase, LedgerStage, ManifestEntry,
  RestoreOperationRecord,
};
use crate::core::config::{RESTORE_CONTROL_SCHEMA_VERSION, RESTORE_CONTROL_SCHEMA_VERSION_V2};
use crate::core::db::pragmas::read_pragma;
use rusqlite::{Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;

/// ahead of the stage it is stored with; a terminal stage has no rank.
pub(super) fn stage_rank(stage: LedgerStage) -> Option<u8> {
  match stage {
    LedgerStage::Accepted => Some(0),
    LedgerStage::Staged => Some(1),
    LedgerStage::Preserving => Some(2),
    LedgerStage::Restoring => Some(3),
    LedgerStage::Verifying => Some(4),
    LedgerStage::Succeeded | LedgerStage::Failed | LedgerStage::NeedsRecovery => None,
  }
}

pub(super) fn phase_rank(phase: ExecutionPhase) -> Option<u8> {
  match phase {
    ExecutionPhase::Accepted => Some(0),
    ExecutionPhase::Staged => Some(1),
    ExecutionPhase::Preserving => Some(2),
    ExecutionPhase::Restoring => Some(3),
    ExecutionPhase::Verifying => Some(4),
    ExecutionPhase::Recovering => None,
  }
}

pub(super) fn is_sha256_hex(value: &str) -> bool {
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

pub(super) fn validate_manifest(label: &str, entries: &[ManifestEntry]) -> Result<(), String> {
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
pub(super) fn validate_operation(operation: &RestoreOperationRecord) -> Result<(), String> {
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
  if let Some(planned) = &operation.planned_preserved_filename {
    if !is_valid_pre_restore_filename(planned) {
      return Err(
        "the planned preservation name does not match the pre-restore naming convention"
          .to_string(),
      );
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
    if let Some(planned) = operation.planned_preserved_filename.as_deref() {
      if planned != filename {
        return Err(
          "the preserved database name does not match the planned preservation target".to_string(),
        );
      }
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

/// Validates every retained operation, rejecting duplicate operation IDs as
/// well as malformed rows (`F5`). Cross-row order is deliberately not
/// constrained: several operations may stay unresolved across crashes, and only
/// the newest one decides startup.
pub(super) fn validate_history(snapshot: &ControlLedgerSnapshot) -> Result<(), String> {
  let mut seen_ids = HashSet::with_capacity(snapshot.operations.len());
  for operation in &snapshot.operations {
    if !seen_ids.insert(operation.operation_id.as_str()) {
      return Err(format!(
        "duplicate operation id '{}'",
        operation.operation_id
      ));
    }
    validate_operation(operation)
      .map_err(|detail| format!("operation {}: {detail}", operation.operation_id))?;
  }
  Ok(())
}

fn require_operations_table(conn: &Connection) -> Result<(), ControlLedgerRead> {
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

fn verify_v2_ledger(conn: &Connection) -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
  require_operations_table(conn)?;
  validate_schema_columns(conn, &V2_COLUMNS).map_err(ControlLedgerRead::Unusable)?;
  let operations = read_operations_v2(conn).map_err(|err| {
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

/// Verifies that an existing ledger file is a complete v3 ledger and that
/// every retained operation is usable.
pub(super) fn verify_ledger(conn: &Connection) -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
  let version = read_pragma(conn, "user_version").unwrap_or(0);
  if version != RESTORE_CONTROL_SCHEMA_VERSION {
    return Err(ControlLedgerRead::Uninitialized(format!(
      "the restore control ledger has schema version {version}, expected {RESTORE_CONTROL_SCHEMA_VERSION}; refusing to treat it as empty history"
    )));
  }
  require_operations_table(conn)?;
  validate_schema_columns(conn, &V3_COLUMNS).map_err(ControlLedgerRead::Unusable)?;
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

/// Read-only verification for [`inspect_control_ledger`]: accepts verified v3
/// or v2 ledgers without mutating the file; refuses every other version.
pub(super) fn verify_ledger_for_read(
  conn: &Connection,
) -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
  match read_pragma(conn, "user_version").unwrap_or(0) {
    RESTORE_CONTROL_SCHEMA_VERSION => verify_ledger(conn),
    RESTORE_CONTROL_SCHEMA_VERSION_V2 => verify_v2_ledger(conn),
    version => Err(ControlLedgerRead::Uninitialized(format!(
      "the restore control ledger has schema version {version}, expected {RESTORE_CONTROL_SCHEMA_VERSION}; refusing to treat it as empty history"
    ))),
  }
}

/// Writable open verification: verifies v3 directly, or transactionally
/// upgrades a verified v2 ledger to v3 inside `BEGIN IMMEDIATE ... COMMIT`,
/// validating both the original v2 schema/history before migration and the
/// resulting v3 schema/history before commit.
pub(super) fn verify_or_migrate_ledger(
  conn: &Connection,
) -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
  match read_pragma(conn, "user_version").unwrap_or(0) {
    RESTORE_CONTROL_SCHEMA_VERSION => verify_ledger(conn),
    RESTORE_CONTROL_SCHEMA_VERSION_V2 => {
      conn.execute_batch("BEGIN IMMEDIATE").map_err(|err| {
        ControlLedgerRead::Unusable(format!(
          "the restore control ledger migration transaction could not start: {err}"
        ))
      })?;
      let migrated = (|| -> Result<ControlLedgerSnapshot, ControlLedgerRead> {
        let version = read_pragma(conn, "user_version").unwrap_or(0);
        if version == RESTORE_CONTROL_SCHEMA_VERSION {
          return verify_ledger(conn);
        }
        if version != RESTORE_CONTROL_SCHEMA_VERSION_V2 {
          return Err(ControlLedgerRead::Uninitialized(format!(
            "the restore control ledger has schema version {version}, expected {RESTORE_CONTROL_SCHEMA_VERSION}; refusing to treat it as empty history"
          )));
        }
        let v2_snapshot = verify_v2_ledger(conn)?;
        conn
          .execute_batch("ALTER TABLE restore_operations ADD COLUMN planned_preserved_filename TEXT")
          .map_err(|err| {
            ControlLedgerRead::Unusable(format!(
              "the restore control ledger v2->v3 schema upgrade failed: {err}"
            ))
          })?;
        conn
          .pragma_update(None, "user_version", RESTORE_CONTROL_SCHEMA_VERSION)
          .map_err(|err| {
            ControlLedgerRead::Unusable(format!(
              "the restore control ledger schema version update failed: {err}"
            ))
          })?;
        let v3_snapshot = verify_ledger(conn)?;
        if v3_snapshot.operations.len() != v2_snapshot.operations.len() {
          return Err(ControlLedgerRead::Unusable(
            "the restore control ledger row count changed during v2->v3 migration".to_string(),
          ));
        }
        Ok(v3_snapshot)
      })();
      match migrated {
        Ok(snapshot) => {
          if let Err(err) = conn.execute_batch("COMMIT") {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(ControlLedgerRead::Unusable(format!(
              "the restore control ledger migration could not commit: {err}"
            )));
          }
          Ok(snapshot)
        }
        Err(fault) => {
          let _ = conn.execute_batch("ROLLBACK");
          Err(fault)
        }
      }
    }
    version => Err(ControlLedgerRead::Uninitialized(format!(
      "the restore control ledger has schema version {version}, expected {RESTORE_CONTROL_SCHEMA_VERSION}; refusing to treat it as empty history"
    ))),
  }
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
  match verify_ledger_for_read(&conn) {
    Ok(snapshot) => ControlLedgerRead::Ready(snapshot),
    Err(fault) => fault,
  }
}

/// Offline non-mutating control-ledger inspection over
/// [`crate::core::db::inspect::open_for_inspection`].
///
/// Used exclusively by offline startup/recovery paths (`reconcile_startup`,
/// `recorded_recovery`, `recorded_recovery_for` — `F09`) so inspecting an
/// existing `restore-control.sqlite` never writes to it or creates `-wal`/`-shm`
/// sidecars (while runtime status polling and restore writes continue using
/// [`inspect_control_ledger`] and [`open_control_connection`]).
pub fn inspect_control_ledger_offline(data_dir: &Path) -> ControlLedgerRead {
  if data_dir.as_os_str().is_empty() {
    return ControlLedgerRead::Absent;
  }
  let path = control_ledger_path(data_dir);
  match crate::core::db::inspect::open_for_inspection(&path) {
    crate::core::db::inspect::InspectOpen::Missing => ControlLedgerRead::Absent,
    crate::core::db::inspect::InspectOpen::EmptyFile => {
      ControlLedgerRead::Uninitialized("the restore control ledger is empty".to_string())
    }
    crate::core::db::inspect::InspectOpen::CorruptHeader(_) => {
      ControlLedgerRead::Unusable("the restore control ledger is not a SQLite database".to_string())
    }
    crate::core::db::inspect::InspectOpen::IoOrLockError(detail) => {
      ControlLedgerRead::Unusable(detail)
    }
    crate::core::db::inspect::InspectOpen::Ready(insp) => {
      // Check header bytes [18..=19] (`[2, 2]` = WAL): `PRAGMA journal_mode` reports `"delete"` under `immutable=1`.
      let mut hdr = [0u8; 20];
      let wal_ok = std::fs::File::open(&path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut hdr))
        .map(|()| hdr[18] == 2 && hdr[19] == 2);
      match wal_ok {
        Ok(true) => {}
        Ok(false) => {
          return ControlLedgerRead::Uninitialized("restore control ledger is not WAL".to_string());
        }
        Err(e) => {
          return ControlLedgerRead::Uninitialized(format!("cannot read ledger header: {e}"));
        }
      }
      verify_ledger_for_read(insp.conn()).map_or_else(|fault| fault, ControlLedgerRead::Ready)
    }
  }
}
