//! Startup reconciliation between the main database's generation and the
//! control ledger (plan §7.2, ADR-061 decision 3).
//!
//! The generation found in the main database is authoritative. The ledger is
//! history: it can record that an operation succeeded, that it did not, or that
//! the operator must recover - but it never authorizes startup when the current
//! generation contradicts the latest committed generation. Only the **newest
//! unresolved** operation is ever matched, so consecutive restores form a
//! generation chain.
//!
//! The whole matrix is a pure decision over three inputs (the main database's
//! generation, the ledger read, and whether restore evidence exists); applying
//! the decision is the only part that writes.

mod decision;

use super::generation::{read_generation_file, GenerationState};
use super::ledger::{
  control_ledger_path, inspect_control_ledger_offline, ControlLedger, ControlLedgerRead,
  LedgerStage,
};
use super::leftovers::has_any_restore_artifacts;
use super::verify::prove_database_with_policy;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::{LogContext, Logger};
use crate::features::backup::validation::SchemaValidationPolicy;
pub use decision::decide_startup;
use decision::{decide_unfinished_recovery, decide_unreadable_ledger_with_evidence};
use std::path::Path;

struct SilentLogger;

impl Logger for SilentLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

/// The decision for one startup, one per row (or row group) of the matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDecision {
  /// Rows 1, 5 (no restore evidence) and 7: start normally. Row 6 starts too,
  /// but with restores disabled until the ledger is resolved.
  Proceed { restore_disabled: Option<String> },
  /// Row 8/14: the newest unresolved operation's restored generation is
  /// committed in the main database. Record success and keep the history.
  RecordSuccess { operation_id: String },
  /// Rows 9/13: the newest unresolved operation did not restore; the main
  /// database still has the expected original generation. Record it as
  /// unsuccessful and keep the history.
  RecordUnsuccessful { operation_id: String },
  /// Rows 3, 10 and 11: an operation is recorded but the database cannot be
  /// proven to hold any of its generations. Only exceptional recovery from the
  /// exact recorded artifact may proceed.
  RecoveryRequired {
    operation_id: Option<String>,
    detail: String,
  },
  /// Rows 2, 4, 5 (with restore evidence), 12 and 15: refuse to start. Never
  /// create an empty database or an empty history.
  FailClosed { detail: String },
}

impl StartupDecision {
  pub fn refuses_startup(&self) -> bool {
    matches!(
      self,
      StartupDecision::FailClosed { .. } | StartupDecision::RecoveryRequired { .. }
    )
  }
}

/// The generation a readable main database carries, normalised to the
/// baseline when no restore has run.
fn main_generation(state: &GenerationState) -> Option<String> {
  state.normalized()
}

/// Whether anything on disk suggests restore history that an absent ledger
/// would lose: a generation beyond the baseline or any restore artifact
/// (preserved snapshot, staged candidate, partial copy, or quarantine
/// directory), regardless of whether `rtwiki.sqlite` exists (C4). Only when
/// none exist is an absent ledger a clean first initialization (row 5).
fn has_restore_evidence(data_dir: &Path, generation: &GenerationState) -> bool {
  matches!(generation, GenerationState::Value(_)) || has_any_restore_artifacts(data_dir)
}

/// Runs the §7.2 matrix over the current files. Read-only: nothing is created,
/// moved or written. Before authorizing a terminal success or unsuccessful
/// reconciliation on an unresolved operation, repeats full database
/// verification (`integrity_check`, `foreign_key_check`, required schema, and
/// generation) so a database that previously failed verification can never be
/// accepted on generation match alone.
///
/// The control ledger is inspected **before** the live database is read (R1):
/// a read-write connection with `PRAGMA query_only = ON` can still checkpoint,
/// and closing the last WAL connection checkpoints and deletes the WAL/SHM -
/// files an unfinished quarantine manifest pinned byte-for-byte.
pub fn reconcile_startup(data_dir: &Path) -> StartupDecision {
  let ledger = inspect_control_ledger_offline(data_dir);
  reconcile_startup_with(data_dir, ledger, read_generation_file)
}

/// Seam allowing a single scoped startup inspection session to supply both the
/// live generation read and full restore proof without reopening or recopying
/// the database (`F08`).
pub trait StartupLiveProbe {
  fn read_generation(&mut self, database: &Path) -> GenerationState;
  fn prove(
    &mut self,
    database: &Path,
    expected: &[&str],
    logger: &dyn Logger,
  ) -> Result<String, String>;
}

/// Runs startup reconciliation using a caller-supplied offline inspection
/// session so a single scoped handle serves port resolution, generation reads,
/// and full restore proof (`F08`).
pub fn reconcile_startup_with_session(
  data_dir: &Path,
  probe: &mut impl StartupLiveProbe,
) -> StartupDecision {
  let ledger = inspect_control_ledger_offline(data_dir);
  reconcile_startup_with_probes(data_dir, ledger, probe)
}

/// [`reconcile_startup`] with the ledger read already done and the live read as
/// a seam: the ordering test proves `read_live` is never called while an
/// unfinished recovery is recorded.
fn reconcile_startup_with(
  data_dir: &Path,
  ledger: ControlLedgerRead,
  read_live: impl FnOnce(&Path) -> GenerationState,
) -> StartupDecision {
  struct FnProbe<F>(Option<F>);
  impl<F: FnOnce(&Path) -> GenerationState> StartupLiveProbe for FnProbe<F> {
    fn read_generation(&mut self, database: &Path) -> GenerationState {
      self.0.take().expect("read_live called once")(database)
    }
    fn prove(
      &mut self,
      database: &Path,
      expected: &[&str],
      logger: &dyn Logger,
    ) -> Result<String, String> {
      prove_database_with_policy(
        database,
        expected,
        SchemaValidationPolicy::CurrentOrHistorical,
        logger,
      )
    }
  }
  let mut probe = FnProbe(Some(read_live));
  reconcile_startup_with_probes(data_dir, ledger, &mut probe)
}

#[cfg(test)]
pub(crate) fn reconcile_startup_with_migrations(
  data_dir: &Path,
  migrations: &[crate::core::db::migrations::MigrationDef],
) -> StartupDecision {
  struct MigrationsProbe<'a>(&'a [crate::core::db::migrations::MigrationDef]);
  impl StartupLiveProbe for MigrationsProbe<'_> {
    fn read_generation(&mut self, database: &Path) -> GenerationState {
      read_generation_file(database)
    }
    fn prove(
      &mut self,
      database: &Path,
      expected: &[&str],
      logger: &dyn Logger,
    ) -> Result<String, String> {
      super::verify::prove_database_with_migrations(
        database,
        expected,
        self.0,
        SchemaValidationPolicy::CurrentOrHistorical,
        logger,
      )
    }
  }
  let mut probe = MigrationsProbe(migrations);
  reconcile_startup_with_session(data_dir, &mut probe)
}

fn reconcile_startup_with_probes(
  data_dir: &Path,
  ledger: ControlLedgerRead,
  probe: &mut impl StartupLiveProbe,
) -> StartupDecision {
  if let Some(decision) = decide_unfinished_recovery(&ledger) {
    return decision;
  }
  if let Some(decision) = decide_unreadable_ledger_with_evidence(data_dir, &ledger) {
    return decision;
  }
  let database = data_dir.join(DATABASE_FILENAME);
  let generation = probe.read_generation(&database);
  let decision = decide_startup(data_dir, &generation, &ledger);
  let expected = match (&decision, &ledger) {
    (StartupDecision::RecordSuccess { operation_id }, ControlLedgerRead::Ready(snapshot)) => {
      snapshot
        .find(operation_id)
        .map(|op| (operation_id.clone(), op.restored_generation.clone()))
    }
    (StartupDecision::RecordUnsuccessful { operation_id }, ControlLedgerRead::Ready(snapshot)) => {
      snapshot
        .find(operation_id)
        .map(|op| (operation_id.clone(), op.original_generation.clone()))
    }
    _ => None,
  };
  if let Some((operation_id, expected_generation)) = expected {
    if let Err(detail) = probe.prove(&database, &[expected_generation.as_str()], &SilentLogger) {
      return StartupDecision::RecoveryRequired {
        operation_id: Some(operation_id.clone()),
        detail: format!(
          "Restore operation {operation_id} matched generation {expected_generation}, but full database verification failed: {detail}"
        ),
      };
    }
  }
  decision
}

/// Applies a read-only decision: records the terminal history the matrix
/// proved, or creates the ledger on a normal start. A refusal writes nothing.
pub fn apply_startup_decision(data_dir: &Path, decision: &StartupDecision) -> Result<(), String> {
  if data_dir.as_os_str().is_empty() {
    return Ok(());
  }
  match decision {
    StartupDecision::Proceed { restore_disabled } => {
      if restore_disabled.is_none() && !control_ledger_path(data_dir).exists() {
        ControlLedger::init_new(data_dir)?;
      }
      Ok(())
    }
    StartupDecision::RecordSuccess { operation_id } => {
      let ledger = ControlLedger::open_existing(data_dir)?;
      ledger
        .resolve_terminal(
          operation_id,
          LedgerStage::Succeeded,
          Some("reconciled at startup: the restored generation is committed"),
          &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        )
        .map_err(|err| err.0)?;
      Ok(())
    }
    StartupDecision::RecordUnsuccessful { operation_id } => {
      let ledger = ControlLedger::open_existing(data_dir)?;
      ledger
        .resolve_terminal(
          operation_id,
          LedgerStage::Failed,
          Some("reconciled at startup: the live database kept the original generation"),
          &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        )
        .map_err(|err| err.0)?;
      Ok(())
    }
    StartupDecision::RecoveryRequired { .. } | StartupDecision::FailClosed { .. } => Ok(()),
  }
}

#[cfg(test)]
mod tests;
