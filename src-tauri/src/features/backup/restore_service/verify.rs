//! Full proof of a database's identity, shared by the native restore, its
//! settlement and recovery (plan §7.1, §8 step 15).
//!
//! `quick_check` alone is never proof: it skips the index-order checks and says
//! nothing about foreign keys, the schema this build needs, or which database
//! the file actually is. Proving that a database is recovered requires all of:
//! `integrity_check`, `foreign_key_check`, the schema check and the generation
//! identity.

use super::generation::{read_generation_file, GenerationState};
use super::ledger::{inspect_control_ledger, ControlLedgerRead};
use crate::core::logging::Logger;
use crate::features::backup::models::ValidationOutcome;
use crate::features::backup::validation::validate_backup_file;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// The generations that identify the database after an uncertain restore: the
/// operation's recorded original and restored generations from the control
/// ledger. The control ledger is the single durable record; there is no JSON
/// journal fallback.
///
/// Empty means nothing identifies the database: no proof is possible and
/// settlement must fail closed.
pub fn recorded_generations(data_dir: &Path, operation_id: &str) -> Vec<String> {
  if let ControlLedgerRead::Ready(snapshot) = inspect_control_ledger(data_dir) {
    if let Some(operation) = snapshot.find(operation_id) {
      return vec![
        operation.original_generation.clone(),
        operation.restored_generation.clone(),
      ];
    }
  }
  Vec::new()
}

/// Proves that `path` is an intact RTWiki database whose generation is one of
/// `allowed`. Returns the matching generation, or a refusal explaining which
/// proof failed.
///
/// This opens its own read-only connection: it never writes and never creates.
pub fn prove_database(
  path: &Path,
  allowed: &[&str],
  logger: &dyn Logger,
) -> Result<String, String> {
  if !path.is_file() {
    return Err("the database file is missing".to_string());
  }
  // Integrity, foreign keys and the migration schema in one audited sequence.
  match validate_backup_file(path, logger) {
    ValidationOutcome::Ok(_) => {}
    ValidationOutcome::Err(reason) => {
      return Err(format!("the database did not pass validation ({reason:?})"))
    }
  }
  // The generation is the identity: a structurally valid database that is not
  // one of the expected generations is an uncertain state, not a recovery.
  let generation = match read_generation_file(path) {
    GenerationState::Baseline => crate::features::settings::repo::GENERATION_BASELINE.to_string(),
    GenerationState::Value(generation) => generation,
    GenerationState::Absent => return Err("the database file is missing".to_string()),
    GenerationState::Unreadable(detail) => {
      return Err(format!("the database generation cannot be read: {detail}"))
    }
  };
  if !allowed.contains(&generation.as_str()) {
    return Err(format!(
      "the database generation {generation} is not one of the expected generations ({})",
      allowed.join(", ")
    ));
  }
  // The wiki schema itself: a database with no pages table is not this wiki,
  // whatever it says about migrations.
  let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .map_err(|err| format!("the database cannot be opened read-only: {err}"))?;
  let pages: i64 = conn
    .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
    .map_err(|err| format!("the database has no readable pages table: {err}"))?;
  let _ = pages;
  Ok(generation)
}
