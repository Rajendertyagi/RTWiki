use super::super::types::is_valid_pre_restore_filename;
use super::connection::{
  db_error, latch_write_failure, latched_write_failure, open_control_connection,
  open_control_connection_with_flags, row_to_record, CREATE_OPERATIONS_TABLE, NOT_IN_RECOVERY,
  SELECT_COLUMNS,
};
use super::control_ledger_path;
use super::types::{
  ControlLedgerRead, ExecutionPhase, LedgerStage, LedgerWriteError, ManifestEntry,
  RestoreOperationRecord,
};
use super::validation::{
  is_bare_name, is_sha256_hex, validate_manifest, validate_operation, verify_or_migrate_ledger,
};
use crate::core::config::RESTORE_CONTROL_SCHEMA_VERSION;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};

/// The writable ledger handle. Every method opens a short-lived connection
/// through [`open_control_connection`]; nothing keeps a connection or a lock
/// across a restore step.
#[derive(Debug, Clone)]
pub struct ControlLedger {
  pub(super) path: PathBuf,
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
    verify_or_migrate_ledger(&conn).map_err(|fault| match fault {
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
      verify_or_migrate_ledger(&conn).map_err(|fault| match fault {
        ControlLedgerRead::Uninitialized(detail) | ControlLedgerRead::Unusable(detail) => detail,
        _ => "the restore control ledger cannot be used".to_string(),
      })?;
    }
    Ok(Self { path })
  }

  /// Runs one write on a fresh connection. A failure is latched for the
  /// process before it is returned.
  pub(super) fn write<T>(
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
    if record.stage == LedgerStage::Accepted
      && !record
        .planned_preserved_filename
        .as_deref()
        .is_some_and(is_valid_pre_restore_filename)
    {
      return Err(LedgerWriteError(
        "an accepted restore operation must record a valid planned preservation filename"
          .to_string(),
      ));
    }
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
           phase, recovery_manifest, planned_preserved_filename) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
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
          record.planned_preserved_filename,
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
    if !is_valid_pre_restore_filename(preserved_filename) {
      return Err(LedgerWriteError(
        "the preserved name does not match the pre-restore naming convention".to_string(),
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
             AND (planned_preserved_filename IS NULL OR planned_preserved_filename = ?2) \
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
