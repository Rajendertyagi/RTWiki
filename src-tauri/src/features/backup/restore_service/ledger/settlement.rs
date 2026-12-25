use super::connection::{row_to_record, NOT_IN_RECOVERY, SELECT_COLUMNS};
use super::store::ControlLedger;
use super::types::{
  ExecutionPhase, LedgerStage, LedgerWriteError, ManifestEntry, RestoreOperationRecord,
};
use super::validation::validate_manifest;
use crate::core::config::RESTORE_CONTROL_RETAINED_OPERATIONS;
use rusqlite::{params, OptionalExtension};

impl ControlLedger {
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
}
