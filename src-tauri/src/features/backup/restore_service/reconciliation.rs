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

use super::generation::{read_generation_file, GenerationState};
use super::ledger::{
  control_ledger_path, inspect_control_ledger, ControlLedger, ControlLedgerRead, LedgerStage,
  RestoreOperationRecord,
};
use super::leftovers::{has_any_restore_artifacts, has_unresolved_restore_evidence};
use super::recovery::select_recovery_operation;
use super::verify::prove_database;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::{LogContext, Logger};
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

/// R1: whether any unresolved operation has an unfinished recovery that must
/// be resumed before the live database may be opened at all. The decision
/// uses the control ledger alone.
///
/// The operation is the one [`select_recovery_operation`] chooses - the same
/// function the recovery dialog and execution derive from, so startup can
/// never refuse on one operation while recovery acts on another. Every
/// unresolved operation is inspected, not only the newest: an older row's
/// unfinished quarantine still pinned live files byte-for-byte. Several
/// operations with recovery evidence are ambiguous and refuse startup.
fn decide_unfinished_recovery(ledger: &ControlLedgerRead) -> Option<StartupDecision> {
  let ControlLedgerRead::Ready(snapshot) = ledger else {
    return None;
  };
  match select_recovery_operation(snapshot) {
    Ok(Some(operation)) => Some(StartupDecision::RecoveryRequired {
      operation_id: Some(operation.operation_id.clone()),
      detail: format!(
        "Restore operation {} has an unfinished recovery ({}). It must be resumed before RTWiki reads the live database.",
        operation.operation_id, operation.stage
      ),
    }),
    Ok(None) => None,
    // Several operations with recovery evidence: the selection refuses to
    // order them, and startup must not pick one by row order.
    Err(detail) => Some(StartupDecision::FailClosed { detail }),
  }
}

/// A ledger that cannot be read - including one that is missing - never
/// authorizes opening the live database while unresolved restore artifacts
/// exist on disk: opening it can checkpoint and delete the WAL/SHM files an
/// unfinished quarantine pinned byte-for-byte. The ordinary degraded start
/// (serve with restores disabled) applies only when no such evidence exists.
///
/// A directory that cannot be inspected is uncertainty, not the absence of
/// evidence: the guard refuses rather than conclude that no quarantine exists.
fn decide_unreadable_ledger_with_evidence(
  data_dir: &Path,
  ledger: &ControlLedgerRead,
) -> Option<StartupDecision> {
  let detail = match ledger {
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => {
      format!("The restore control ledger cannot be read ({detail})")
    }
    ControlLedgerRead::Absent => "The restore control ledger is missing".to_string(),
    ControlLedgerRead::Ready(_) => return None,
  };
  match has_unresolved_restore_evidence(data_dir) {
    Ok(false) => None,
    Ok(true) => Some(StartupDecision::FailClosed {
      detail: format!(
        "{detail} and unresolved restore files exist (a quarantine directory, a staged candidate or a partial copy). RTWiki will not open the live database until they are resolved."
      ),
    }),
    Err(scan) => Some(StartupDecision::FailClosed {
      detail: format!(
        "{detail} and the restore files cannot be inspected ({scan}). RTWiki will not open the live database because it cannot prove that no unfinished quarantine pinned it."
      ),
    }),
  }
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
  let ledger = inspect_control_ledger(data_dir);
  reconcile_startup_with(data_dir, ledger, read_generation_file)
}

/// [`reconcile_startup`] with the ledger read already done and the live read as
/// a seam: the ordering test proves `read_live` is never called while an
/// unfinished recovery is recorded.
fn reconcile_startup_with(
  data_dir: &Path,
  ledger: ControlLedgerRead,
  read_live: impl FnOnce(&Path) -> GenerationState,
) -> StartupDecision {
  if let Some(decision) = decide_unfinished_recovery(&ledger) {
    return decision;
  }
  if let Some(decision) = decide_unreadable_ledger_with_evidence(data_dir, &ledger) {
    return decision;
  }
  let database = data_dir.join(DATABASE_FILENAME);
  let generation = read_live(&database);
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
    if let Err(detail) = prove_database(&database, &[expected_generation.as_str()], &SilentLogger) {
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

/// The pure matrix. `generation` is the main database read, `ledger` the
/// control-ledger read.
pub fn decide_startup(
  data_dir: &Path,
  generation: &GenerationState,
  ledger: &ControlLedgerRead,
) -> StartupDecision {
  match (generation, ledger) {
    // 1: fresh install only when no restore artifacts exist; otherwise a
    // missing live database and missing ledger indicate lost state.
    (GenerationState::Absent, ControlLedgerRead::Absent) => {
      if has_any_restore_artifacts(data_dir) {
        StartupDecision::FailClosed {
          detail: "The live database and restore control ledger are missing, but restore artifacts exist. RTWiki will not create an empty database.".to_string(),
        }
      } else {
        StartupDecision::Proceed {
          restore_disabled: None,
        }
      }
    }
    // 2: a database cannot vanish while history exists - and a corrupt
    // history is never recreated empty.
    (GenerationState::Absent, ControlLedgerRead::Unusable(detail))
    | (GenerationState::Absent, ControlLedgerRead::Uninitialized(detail)) => {
      StartupDecision::FailClosed {
        detail: format!(
          "The live database is missing and the restore control ledger cannot be read ({detail}). RTWiki will not create an empty database."
        ),
      }
    }
    // 3: an active operation with no live database: exceptional recovery may
    // restore the recorded snapshot only.
    (GenerationState::Absent, ControlLedgerRead::Ready(snapshot))
      if snapshot.newest_unresolved().is_some() =>
    {
      let operation = snapshot.newest_unresolved().expect("checked");
      StartupDecision::RecoveryRequired {
        operation_id: Some(operation.operation_id.clone()),
        detail: format!(
          "The live database is missing but restore operation {} is unresolved ({}).",
          operation.operation_id, operation.stage
        ),
      }
    }
    // 4: history exists but the database is gone with no operation to explain
    // it: recover only from recorded artifacts. An empty ledger is not
    // history, so a first start that created the ledger and then failed to
    // open the database is still a fresh install.
    (GenerationState::Absent, ControlLedgerRead::Ready(snapshot)) if snapshot.has_history() => {
      StartupDecision::FailClosed {
        detail: "The live database is missing while restore history exists. RTWiki will not create an empty database; recover it from a recorded artifact.".to_string(),
      }
    }
    (GenerationState::Absent, ControlLedgerRead::Ready(_)) => {
      if has_any_restore_artifacts(data_dir) {
        StartupDecision::FailClosed {
          detail: "The live database is missing and the restore control ledger is empty, but restore artifacts exist. RTWiki will not create an empty database.".to_string(),
        }
      } else {
        StartupDecision::Proceed {
          restore_disabled: None,
        }
      }
    }
    // 5: first initialization only when no restore evidence exists.
    (readable, ControlLedgerRead::Absent) if readable.is_readable() => {
      if has_restore_evidence(data_dir, generation) {
        StartupDecision::FailClosed {
          detail: "Restore evidence exists but its control ledger is missing. The history is treated as lost: RTWiki will not recreate an empty history.".to_string(),
        }
      } else {
        StartupDecision::Proceed {
          restore_disabled: None,
        }
      }
    }
    // 6: the database may serve, but no restore may start until the ledger is
    // resolved. It is never reset.
    (readable, ControlLedgerRead::Unusable(detail)) if readable.is_readable() => {
      StartupDecision::Proceed {
        restore_disabled: Some(format!(
          "Restore history is unavailable ({detail}); restore is disabled until it is resolved."
        )),
      }
    }
    // 15: a partially initialized or unknown-version ledger is not an empty
    // history: refuse.
    (readable, ControlLedgerRead::Uninitialized(detail)) if readable.is_readable() => {
      StartupDecision::FailClosed {
        detail: format!("The restore control ledger is incomplete ({detail})."),
      }
    }
    // 7 and 12: terminal history only. A successful restore's recorded
    // generation must still be the database's generation.
    (readable, ControlLedgerRead::Ready(snapshot)) if readable.is_readable() => {
      match snapshot.newest_unresolved() {
        None => match snapshot.newest_success() {
          Some(success) => {
            if main_generation(generation).as_deref() == Some(success.restored_generation.as_str())
            {
              StartupDecision::Proceed {
                restore_disabled: None,
              }
            } else {
              // The database is authoritative and contradicts the ledger.
              StartupDecision::FailClosed {
                detail: format!(
                  "The live database generation does not match the last recorded successful restore {}. The restore history never overrides the database.",
                  success.operation_id
                ),
              }
            }
          }
          // R4: no unresolved and no successful operation means the ledger
          // records no identity for this database. The baseline is explained
          // (no restore has run); any other generation is not, and an
          // unexplained generation must fail closed rather than start.
          None => match readable {
            GenerationState::Baseline => StartupDecision::Proceed {
              restore_disabled: None,
            },
            GenerationState::Value(value) => StartupDecision::FailClosed {
              detail: format!(
                "The live database generation {value} has no matching restore record in the control ledger. The restore history never overrides the database, and an unexplained generation is not trusted to start."
              ),
            },
            // The arm above already required a readable generation.
            GenerationState::Absent | GenerationState::Unreadable(_) => {
              StartupDecision::FailClosed {
                detail: "The live database generation cannot be read.".to_string(),
              }
            }
          },
        },
        // 8, 9, 10, 13, 14: only the newest unresolved record decides.
        Some(operation) => decide_newest_operation(generation, operation),
      }
    }
    // 11: unreadable database with an operation recorded: recovery, never a
    // fresh database.
    (GenerationState::Unreadable(_), ControlLedgerRead::Ready(snapshot))
      if snapshot.newest_unresolved().is_some() =>
    {
      let operation = snapshot.newest_unresolved().expect("checked");
      StartupDecision::RecoveryRequired {
        operation_id: Some(operation.operation_id.clone()),
        detail: format!(
          "The live database cannot be read while restore operation {} is unresolved.",
          operation.operation_id
        ),
      }
    }
    // Any remaining unreadable database or unusable ledger: fail closed.
    (GenerationState::Unreadable(detail), _) => StartupDecision::FailClosed {
      detail: format!("The live database cannot be read ({detail}). RTWiki will not create an empty database."),
    },
    // 15 and any ledger that is not a complete supported ledger.
    (_, ControlLedgerRead::Unusable(detail)) => StartupDecision::FailClosed {
      detail: format!("The restore control ledger cannot be used ({detail})."),
    },
    // Unreachable for the covered pairs above; fail closed rather than guess.
    (generation, ledger) => StartupDecision::FailClosed {
      detail: format!("The startup restore state is not recognised ({generation:?}, {ledger:?})."),
    },
  }
}

/// Rows 8, 9, 10, 13 and 14: match the newest unresolved operation only.
/// An operation already marked `NeedsRecovery` or carrying an active quarantine
/// is never promoted to success on generation match alone.
fn decide_newest_operation(
  generation: &GenerationState,
  operation: &RestoreOperationRecord,
) -> StartupDecision {
  if operation.quarantine_filename.is_some() || operation.manifest.is_some() {
    return StartupDecision::RecoveryRequired {
      operation_id: Some(operation.operation_id.clone()),
      detail: format!(
        "Restore operation {} requires recovery ({}); complete exceptional recovery before starting RTWiki.",
        operation.operation_id, operation.stage
      ),
    };
  }
  if operation.stage == LedgerStage::NeedsRecovery {
    // R2: a failure before any destructive step (a close or reopen failure)
    // leaves the original database untouched, and recovery would otherwise
    // demand a preserved snapshot that was never recorded. When the live
    // database still carries O, the matrix settles it as an unsuccessful
    // restore; `reconcile_startup` runs the full database proof before
    // applying that decision. A phase of `preserving` or later keeps
    // demanding exceptional recovery, and `NeedsRecovery` is never promoted
    // to success.
    if operation.phase.is_pre_destructive() {
      if let Some(current) = main_generation(generation) {
        if current == operation.original_generation {
          return StartupDecision::RecordUnsuccessful {
            operation_id: operation.operation_id.clone(),
          };
        }
      }
    }
    return StartupDecision::RecoveryRequired {
      operation_id: Some(operation.operation_id.clone()),
      detail: format!(
        "Restore operation {} requires recovery ({}); complete exceptional recovery before starting RTWiki.",
        operation.operation_id, operation.stage
      ),
    };
  }
  let Some(current) = main_generation(generation) else {
    return StartupDecision::RecoveryRequired {
      operation_id: Some(operation.operation_id.clone()),
      detail: format!(
        "Restore operation {} is unresolved and the live database has no readable generation.",
        operation.operation_id
      ),
    };
  };
  if current == operation.restored_generation {
    // 8/14: the copy committed. But a row that never reached the copy
    // (`accepted`, `staged`, `preserving`) cannot explain a database already
    // carrying its restored generation: the record and the database
    // disagree, and the restored generation is never trusted from a stage
    // that cannot have committed it.
    if matches!(
      operation.stage,
      LedgerStage::Accepted | LedgerStage::Staged | LedgerStage::Preserving
    ) {
      return StartupDecision::RecoveryRequired {
        operation_id: Some(operation.operation_id.clone()),
        detail: format!(
          "Restore operation {} is recorded at '{}' but the live database already has its restored generation {}. The record cannot explain the database.",
          operation.operation_id, operation.stage, operation.restored_generation
        ),
      };
    }
    StartupDecision::RecordSuccess {
      operation_id: operation.operation_id.clone(),
    }
  } else if current == operation.original_generation {
    // 9/13: the copy did not commit. Matching an older restore's history is
    // deliberately impossible: only this operation is compared.
    StartupDecision::RecordUnsuccessful {
      operation_id: operation.operation_id.clone(),
    }
  } else {
    // 10: neither generation: the database is not proven to be either side.
    StartupDecision::RecoveryRequired {
      operation_id: Some(operation.operation_id.clone()),
      detail: format!(
        "Restore operation {} expected generation {} or {} but the live database has {current}.",
        operation.operation_id, operation.original_generation, operation.restored_generation
      ),
    }
  }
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
mod tests {
  use super::*;
  use crate::features::backup::restore_service::ledger::{
    ControlLedgerSnapshot, ExecutionPhase, ManifestEntry,
  };
  use crate::features::settings::repo::new_generation;

  struct TempDir(std::path::PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-reconcile-{label}-{}", uuid::Uuid::new_v4()));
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

  fn operation(
    id: &str,
    stage: LedgerStage,
    original: &str,
    restored: &str,
  ) -> RestoreOperationRecord {
    let mut record = RestoreOperationRecord::accepted(
      id.to_string(),
      original.to_string(),
      restored.to_string(),
      Some("rtwiki-backup-daily".to_string()),
      "2026-12-22T00:00:00.000Z",
    );
    record.stage = stage;
    // A phase that the stage could not have followed is an unusable record,
    // so fixtures carry the phase the real pipeline would have written.
    record.phase = match stage {
      LedgerStage::Accepted => ExecutionPhase::Accepted,
      LedgerStage::Staged => ExecutionPhase::Staged,
      LedgerStage::Preserving => ExecutionPhase::Preserving,
      LedgerStage::Restoring => ExecutionPhase::Restoring,
      LedgerStage::Verifying | LedgerStage::Succeeded => ExecutionPhase::Verifying,
      // Terminal failure keeps the caller's phase (R2 needs the
      // pre-destructive default); the least destructive one is `accepted`.
      LedgerStage::Failed | LedgerStage::NeedsRecovery => ExecutionPhase::Accepted,
    };
    // The copy/verify stages and a success are only legal after the preserved
    // identity is recorded; the ledger refuses them without it.
    if matches!(
      stage,
      LedgerStage::Restoring | LedgerStage::Verifying | LedgerStage::Succeeded
    ) {
      record.preserved_filename = Some("rtwiki.pre-restore-fixture.sqlite".to_string());
      record.preserved_sha256 = Some("a".repeat(64));
      record.preserved_size = Some(1);
    }
    record
  }

  fn snapshot(operations: Vec<RestoreOperationRecord>) -> ControlLedgerRead {
    ControlLedgerRead::Ready(ControlLedgerSnapshot { operations })
  }

  fn dir() -> TempDir {
    TempDir::new("matrix")
  }

  /// Row 1.
  #[test]
  fn row_1_fresh_install_proceeds() {
    let dir = dir();
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Absent,
        &ControlLedgerRead::Absent
      ),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// Row 2.
  #[test]
  fn row_2_absent_database_with_corrupt_ledger_fails_closed() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Absent,
        &ControlLedgerRead::Unusable("corrupt".to_string())
      ),
      StartupDecision::FailClosed { .. }
    ));
  }

  /// Row 3.
  #[test]
  fn row_3_absent_database_with_active_operation_requires_recovery() {
    let dir = dir();
    let decision = decide_startup(
      dir.path(),
      &GenerationState::Absent,
      &snapshot(vec![operation(
        "op-1",
        LedgerStage::Restoring,
        "baseline",
        "r1",
      )]),
    );
    assert!(matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-1"
    ));
  }

  /// Row 4.
  #[test]
  fn row_4_absent_database_with_settled_history_fails_closed() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Absent,
        &snapshot(vec![operation(
          "op-1",
          LedgerStage::Succeeded,
          "baseline",
          "r1"
        )])
      ),
      StartupDecision::FailClosed { .. }
    ));
    // An empty ledger is not history: a first start that created it and then
    // failed before the database opened still starts fresh.
    assert_eq!(
      decide_startup(dir.path(), &GenerationState::Absent, &snapshot(Vec::new())),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// Row 5, both halves: no evidence is first initialization; any evidence is
  /// lost history and refuses.
  #[test]
  fn row_5_first_initialization_only_without_restore_evidence() {
    let dir = dir();
    {
      let conn = rusqlite::Connection::open(dir.path().join(DATABASE_FILENAME)).expect("db");
      conn
        .execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
        .expect("settings");
    }
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Baseline,
        &ControlLedgerRead::Absent
      ),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );

    // A generation beyond the baseline is restore evidence.
    let generation = GenerationState::Value(new_generation());
    assert!(matches!(
      decide_startup(dir.path(), &generation, &ControlLedgerRead::Absent),
      StartupDecision::FailClosed { .. }
    ));
    // A preserved pre-restore file with a missing control ledger IS restore
    // evidence (C4): startup must fail closed instead of silently recreating an
    // empty history.
    std::fs::write(
      dir
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved");
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Baseline,
        &ControlLedgerRead::Absent
      ),
      StartupDecision::FailClosed { .. }
    ));
    // A refusing leftover (no live DB, preserved copy present) is still caught
    // by the file scan; an absent ledger with an absent DB follows row 1, so the
    // leftover/startup refusal remains the file-scan's job.
    let dir2 = TempDir::new("matrix-leftover");
    std::fs::write(
      dir2
        .path()
        .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"preserved",
    )
    .expect("preserved");
    assert!(
      super::super::leftovers::assess_restore_leftovers(dir2.path())
        .is_some_and(|leftover| leftover.refuses_startup())
    );
  }

  /// Row 6: the database may serve, restores may not.
  #[test]
  fn row_6_corrupt_ledger_serves_with_restore_disabled() {
    let dir = dir();
    match decide_startup(
      dir.path(),
      &GenerationState::Value("g".to_string()),
      &ControlLedgerRead::Unusable("corrupt".to_string()),
    ) {
      StartupDecision::Proceed {
        restore_disabled: Some(detail),
      } => assert!(detail.contains("disabled")),
      other => panic!("{other:?}"),
    }
  }

  /// Row 7.
  #[test]
  fn row_7_terminal_history_only_proceeds() {
    let dir = dir();
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("r1".to_string()),
        &snapshot(vec![operation(
          "op-1",
          LedgerStage::Succeeded,
          "baseline",
          "r1"
        )])
      ),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
    // An empty but valid ledger is terminal history too.
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Baseline,
        &snapshot(Vec::new())
      ),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// Row 8.
  #[test]
  fn row_8_restored_generation_records_success() {
    let dir = dir();
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("r1".to_string()),
        &snapshot(vec![operation("op-1", LedgerStage::Verifying, "o1", "r1")])
      ),
      StartupDecision::RecordSuccess {
        operation_id: "op-1".to_string()
      }
    );
  }

  /// Row 8, guarded: a stage that cannot have committed the copy never
  /// explains a live database already carrying its restored generation.
  #[test]
  fn row_8_pre_copy_stage_with_restored_generation_requires_recovery() {
    let dir = dir();
    for stage in [
      LedgerStage::Accepted,
      LedgerStage::Staged,
      LedgerStage::Preserving,
    ] {
      assert!(
        matches!(
          decide_startup(
            dir.path(),
            &GenerationState::Value("r1".to_string()),
            &snapshot(vec![operation("op-1", stage, "o1", "r1")])
          ),
          StartupDecision::RecoveryRequired { .. }
        ),
        "stage {stage} must not be promoted to success"
      );
    }
  }

  /// Row 9.
  #[test]
  fn row_9_original_generation_records_unsuccessful() {
    let dir = dir();
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("o1".to_string()),
        &snapshot(vec![operation("op-1", LedgerStage::Restoring, "o1", "r1")])
      ),
      StartupDecision::RecordUnsuccessful {
        operation_id: "op-1".to_string()
      }
    );
  }

  /// Row 10.
  #[test]
  fn row_10_neither_generation_requires_recovery() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("other".to_string()),
        &snapshot(vec![operation("op-1", LedgerStage::Restoring, "o1", "r1")])
      ),
      StartupDecision::RecoveryRequired { .. }
    ));
  }

  /// Row 11.
  #[test]
  fn row_11_unreadable_database_with_operation_requires_recovery() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Unreadable("corrupt".to_string()),
        &snapshot(vec![operation(
          "op-1",
          LedgerStage::NeedsRecovery,
          "o1",
          "r1"
        )])
      ),
      StartupDecision::RecoveryRequired { .. }
    ));
  }

  /// Row 12: terminal success never overrides a contradicting database.
  #[test]
  fn row_12_terminal_success_contradicted_by_the_database_fails_closed() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("different".to_string()),
        &snapshot(vec![operation("op-1", LedgerStage::Succeeded, "o1", "r1")])
      ),
      StartupDecision::FailClosed { .. }
    ));
  }

  /// Row 13: matching an older restore's generation is an unsuccessful
  /// restore of the newest operation, never a success.
  #[test]
  fn row_13_older_restored_generation_is_unsuccessful_for_the_newest() {
    let dir = dir();
    let decision = decide_startup(
      dir.path(),
      &GenerationState::Value("r1".to_string()),
      &snapshot(vec![
        operation("op-2", LedgerStage::Accepted, "r1", "r2"),
        operation("op-1", LedgerStage::Succeeded, "o1", "r1"),
      ]),
    );
    assert_eq!(
      decision,
      StartupDecision::RecordUnsuccessful {
        operation_id: "op-2".to_string()
      }
    );
  }

  /// Row 14: the newest operation decides; older history is kept until the
  /// record is terminal.
  #[test]
  fn row_14_newest_restored_generation_is_success() {
    let dir = dir();
    assert_eq!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("r2".to_string()),
        &snapshot(vec![
          operation("op-2", LedgerStage::Verifying, "r1", "r2"),
          operation("op-1", LedgerStage::Succeeded, "o1", "r1"),
        ])
      ),
      StartupDecision::RecordSuccess {
        operation_id: "op-2".to_string()
      }
    );
  }

  /// Row 15.
  #[test]
  fn row_15_partially_initialized_ledger_fails_closed() {
    let dir = dir();
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Baseline,
        &ControlLedgerRead::Uninitialized(
          "the restore control ledger has schema version 0".to_string()
        )
      ),
      StartupDecision::FailClosed { .. }
    ));
  }

  /// End to end: the matrix reads the real files and applies the proven record.
  #[test]
  fn the_matrix_reads_and_applies_a_successful_restore() {
    let dir = dir();
    // A real migrated database carrying generation R.
    let database = dir.path().join(DATABASE_FILENAME);
    {
      let mut conn = rusqlite::Connection::open(&database).expect("db");
      let attachments = dir.path().join("attachments");
      std::fs::create_dir_all(&attachments).expect("attachments");
      crate::core::db::migrations::run_migrations(&mut conn, &attachments, &SilentLogger)
        .expect("migrations");
      crate::features::settings::repo::write_generation_core(&conn, "r1").expect("generation");
    }
    // A ledger with an unresolved operation expecting O -> R.
    let ledger = ControlLedger::open(dir.path()).expect("ledger");
    ledger
      .record_accepted(&operation("op-1", LedgerStage::Verifying, "o1", "r1"))
      .expect("accepted");

    let decision = reconcile_startup(dir.path());
    assert_eq!(
      decision,
      StartupDecision::RecordSuccess {
        operation_id: "op-1".to_string()
      }
    );
    apply_startup_decision(dir.path(), &decision).expect("apply");
    let recorded = ledger.find("op-1").expect("read").expect("present");
    assert_eq!(recorded.stage, LedgerStage::Succeeded);
    // The next start is terminal history.
    assert_eq!(
      reconcile_startup(dir.path()),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
    // The manifest type stays part of the ledger contract.
    let _ = ManifestEntry {
      name: "rtwiki.sqlite".to_string(),
      size: 1,
      sha256: "x".to_string(),
    };
  }

  /// C1: a database matching the expected restored generation `R` that fails
  /// `PRAGMA foreign_key_check` must never be promoted to `RecordSuccess`.
  #[test]
  fn c1_startup_refuses_matching_generation_when_foreign_key_check_fails() {
    let dir = dir();
    let database = dir.path().join(DATABASE_FILENAME);
    {
      let mut conn = rusqlite::Connection::open(&database).expect("db");
      let attachments = dir.path().join("attachments");
      std::fs::create_dir_all(&attachments).expect("attachments");
      crate::core::db::migrations::run_migrations(&mut conn, &attachments, &SilentLogger)
        .expect("migrations");
      crate::features::settings::repo::write_generation_core(&conn, "r-fk").expect("generation");
      // Disable FK enforcement to inject an orphaned parent reference that
      // passes `PRAGMA integrity_check` but fails `PRAGMA foreign_key_check`.
      conn
        .execute_batch(
          "PRAGMA foreign_keys = OFF;
           INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version)
           VALUES ('orphan', 'Orphan', 'body', 'rich', 'missing-parent', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0);",
        )
        .expect("inject fk violation");
    }
    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&operation("op-fk", LedgerStage::Verifying, "o-fk", "r-fk"))
      .expect("accepted");

    let decision = reconcile_startup(dir.path());
    assert!(
      matches!(
        decision,
        StartupDecision::RecoveryRequired {
          operation_id: Some(ref id),
          ref detail,
        } if id == "op-fk" && detail.contains("ForeignKeyViolation")
      ),
      "expected RecoveryRequired on FK violation, got {decision:?}"
    );
  }

  /// C1: an operation already marked `NeedsRecovery` is never promoted to
  /// `RecordSuccess` even if the live database is valid with generation `R`.
  #[test]
  fn c1_startup_never_promotes_needs_recovery_even_with_matching_generation() {
    let dir = dir();
    let database = dir.path().join(DATABASE_FILENAME);
    {
      let mut conn = rusqlite::Connection::open(&database).expect("db");
      let attachments = dir.path().join("attachments");
      std::fs::create_dir_all(&attachments).expect("attachments");
      crate::core::db::migrations::run_migrations(&mut conn, &attachments, &SilentLogger)
        .expect("migrations");
      crate::features::settings::repo::write_generation_core(&conn, "r-nr").expect("generation");
    }
    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&operation(
        "op-nr",
        LedgerStage::NeedsRecovery,
        "o-nr",
        "r-nr",
      ))
      .expect("accepted");

    let decision = reconcile_startup(dir.path());
    assert!(
      matches!(
        decision,
        StartupDecision::RecoveryRequired {
          operation_id: Some(ref id),
          ..
        } if id == "op-nr"
      ),
      "NeedsRecovery must never be promoted: {decision:?}"
    );
  }

  /// C4: a missing ledger with preserved, staged, or quarantine artifacts
  /// always fails closed — both when `rtwiki.sqlite` exists and when it is absent.
  #[test]
  fn c4_missing_ledger_with_preserved_staged_or_quarantine_fails_closed() {
    for (label, artifact, is_dir) in [
      ("preserved", "rtwiki.pre-restore-2026-01-01.sqlite", false),
      (
        "staged",
        super::super::staging::RESTORE_STAGING_FILENAME,
        false,
      ),
      ("quarantine", "rtwiki.restore-quarantine-abc", true),
    ] {
      let d = TempDir::new(&format!("c4-{label}"));
      let path = d.path().join(artifact);
      if is_dir {
        std::fs::create_dir_all(&path).expect("quarantine dir");
      } else {
        std::fs::write(&path, b"artifact").expect("artifact file");
      }
      // Both with live DB present (Row 5) and absent (Row 1).
      assert!(
        matches!(
          decide_startup(
            d.path(),
            &GenerationState::Baseline,
            &ControlLedgerRead::Absent
          ),
          StartupDecision::FailClosed { .. }
        ),
        "{label} with live DB must fail closed"
      );
      assert!(
        matches!(
          decide_startup(
            d.path(),
            &GenerationState::Absent,
            &ControlLedgerRead::Absent
          ),
          StartupDecision::FailClosed { .. }
        ),
        "{label} without live DB must fail closed"
      );
    }
  }

  /// Migrates a real database at the live path and writes `generation`.
  fn migrated_database(dir: &Path, generation: &str) {
    let database = dir.join(DATABASE_FILENAME);
    let mut conn = rusqlite::Connection::open(&database).expect("db");
    let attachments = dir.join("attachments");
    std::fs::create_dir_all(&attachments).expect("attachments");
    crate::core::db::migrations::run_migrations(&mut conn, &attachments, &SilentLogger)
      .expect("migrations");
    crate::features::settings::repo::write_generation_core(&conn, generation).expect("generation");
  }

  /// R1: an unfinished quarantine is answered from the control ledger alone;
  /// the live database is never opened (a read can checkpoint and delete the
  /// WAL/SHM the quarantine manifest pinned).
  #[test]
  fn r1_unfinished_quarantine_is_decided_before_the_live_database_is_read() {
    let quarantine_dir = dir();
    let mut quarantined = operation("op-q", LedgerStage::Restoring, "o1", "r1");
    quarantined.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
    let decision =
      reconcile_startup_with(quarantine_dir.path(), snapshot(vec![quarantined]), |_| {
        panic!("the live database must not be opened while a quarantine is unfinished")
      });
    assert!(
      matches!(
        decision,
        StartupDecision::RecoveryRequired {
          operation_id: Some(ref id),
          ..
        } if id == "op-q"
      ),
      "{decision:?}"
    );

    // The same ordering holds for a needs-recovery operation with a recorded
    // recovery artifact.
    let pending_dir = dir();
    let mut pending = operation("op-p", LedgerStage::NeedsRecovery, "o1", "r1");
    pending.preserved_filename = Some("rtwiki.pre-restore-1.sqlite".to_string());
    let decision = reconcile_startup_with(pending_dir.path(), snapshot(vec![pending]), |_| {
      panic!("the live database must not be opened while a recovery is pending")
    });
    assert!(
      matches!(
        decision,
        StartupDecision::RecoveryRequired {
          operation_id: Some(ref id),
          ..
        } if id == "op-p"
      ),
      "{decision:?}"
    );

    // Without an unfinished recovery the live database is read normally.
    let plain_dir = dir();
    let called = std::cell::Cell::new(false);
    let decision = reconcile_startup_with(plain_dir.path(), snapshot(Vec::new()), |_| {
      called.set(true);
      GenerationState::Baseline
    });
    assert!(called.get(), "an ordinary startup reads the live database");
    assert_eq!(
      decision,
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// R1: every unresolved operation is inspected before the live database is
  /// read, not only the newest: an older row's unfinished quarantine still
  /// pinned live files byte-for-byte, so an ordinary newer row must not let the
  /// read through.
  #[test]
  fn r1_an_older_unresolved_quarantine_blocks_the_live_read() {
    let dir = dir();
    let mut older = operation("op-older", LedgerStage::Restoring, "o1", "r1");
    older.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
    let newer = operation("op-newer", LedgerStage::Accepted, "r1", "r2");
    let decision = reconcile_startup_with(dir.path(), snapshot(vec![newer, older]), |_| {
      panic!("the live database must not be opened while an older quarantine is unfinished")
    });
    assert!(
      matches!(
        decision,
        StartupDecision::RecoveryRequired {
          operation_id: Some(ref id),
          ..
        } if id == "op-older"
      ),
      "{decision:?}"
    );
  }

  /// R1: two unresolved operations that both carry recovery evidence are
  /// ambiguous. The one selection refuses them rather than ordering by row,
  /// and startup fails closed with both ids named.
  #[test]
  fn r1_several_unresolved_quarantines_are_refused_as_ambiguous() {
    let dir = dir();
    let mut first = operation("op-first", LedgerStage::Restoring, "o1", "r1");
    first.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
    let mut second = operation("op-second", LedgerStage::Restoring, "o2", "r2");
    second.quarantine_filename = Some("rtwiki.restore-quarantine-2".to_string());
    let decision = reconcile_startup_with(dir.path(), snapshot(vec![second, first]), |_| {
      panic!("the live database must not be opened while recovery evidence is ambiguous")
    });
    assert!(
      matches!(
        decision,
        StartupDecision::FailClosed { ref detail }
          if detail.contains("op-first") && detail.contains("op-second")
      ),
      "{decision:?}"
    );
  }

  /// R2: the matrix settles a pre-destructive `NeedsRecovery` operation on the
  /// original generation, but keeps demanding recovery after `preserving`,
  /// and never promotes `NeedsRecovery` to success.
  #[test]
  fn r2_matrix_settles_only_pre_destructive_failures() {
    let dir = dir();
    let current = GenerationState::Value("o1".to_string());
    let mut early = operation("op-early", LedgerStage::NeedsRecovery, "o1", "r1");
    early.phase = ExecutionPhase::Staged;
    assert_eq!(
      decide_startup(dir.path(), &current, &snapshot(vec![early])),
      StartupDecision::RecordUnsuccessful {
        operation_id: "op-early".to_string()
      }
    );

    let mut late = operation("op-late", LedgerStage::NeedsRecovery, "o1", "r1");
    late.phase = ExecutionPhase::Preserving;
    assert!(matches!(
      decide_startup(dir.path(), &current, &snapshot(vec![late])),
      StartupDecision::RecoveryRequired { .. }
    ));

    let mut early = operation("op-early", LedgerStage::NeedsRecovery, "o1", "r1");
    early.phase = ExecutionPhase::Staged;
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("r1".to_string()),
        &snapshot(vec![early])
      ),
      StartupDecision::RecoveryRequired { .. }
    ));
  }

  /// R2 end to end: a pre-destructive failure with an intact original settles
  /// as unsuccessful (full proof runs first) and the next start proceeds.
  #[test]
  fn r2_pre_destructive_failure_with_intact_original_settles() {
    let dir = dir();
    migrated_database(dir.path(), "o1");
    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    let earlier = operation("op-0", LedgerStage::Accepted, "o0", "o1");
    ledger.record_accepted(&earlier).expect("op-0");
    // The preserved identity is the evidence the copy stage requires.
    ledger
      .record_preservation(
        "op-0",
        "rtwiki.pre-restore-fixture.sqlite",
        &"a".repeat(64),
        1,
        "t0",
      )
      .expect("op-0 preserved");
    ledger
      .update_stage("op-0", LedgerStage::Verifying, None, "t0")
      .expect("op-0 committed");
    ledger
      .record_terminal("op-0", LedgerStage::Succeeded, None, "t0")
      .expect("op-0 succeeded");
    let mut failed = operation("op-1", LedgerStage::NeedsRecovery, "o1", "r1");
    failed.phase = ExecutionPhase::Staged;
    ledger.record_accepted(&failed).expect("op-1");

    let decision = reconcile_startup(dir.path());
    assert_eq!(
      decision,
      StartupDecision::RecordUnsuccessful {
        operation_id: "op-1".to_string()
      }
    );
    apply_startup_decision(dir.path(), &decision).expect("apply");
    assert_eq!(
      reconcile_startup(dir.path()),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// R2: a failure after the preserving phase still requires exceptional
  /// recovery, even when the live database carries the original generation.
  #[test]
  fn r2_post_preserving_failure_still_requires_recovery() {
    let dir = dir();
    migrated_database(dir.path(), "o1");
    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    let mut failed = operation("op-1", LedgerStage::NeedsRecovery, "o1", "r1");
    failed.phase = ExecutionPhase::Preserving;
    failed.preserved_filename = Some("rtwiki.pre-restore-1.sqlite".to_string());
    failed.preserved_sha256 = Some("a".repeat(64));
    failed.preserved_size = Some(1);
    ledger.record_accepted(&failed).expect("op-1");

    assert!(matches!(
      reconcile_startup(dir.path()),
      StartupDecision::RecoveryRequired { .. }
    ));
  }

  /// R4: without an unresolved or successful operation, a non-baseline live
  /// generation is unexplained and fails closed; the baseline proceeds.
  #[test]
  fn r4_an_unexplained_generation_fails_closed() {
    let dir = dir();
    let history = snapshot(vec![operation("op-1", LedgerStage::Failed, "o1", "r1")]);
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("unexplained".to_string()),
        &history
      ),
      StartupDecision::FailClosed { .. }
    ));
    assert_eq!(
      decide_startup(dir.path(), &GenerationState::Baseline, &history),
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// H2: an unfinished quarantine (directory name or manifest recorded) blocks
  /// normal startup reconciliation even when the live generation matches.
  #[test]
  fn h2_startup_blocks_unfinished_quarantine_and_partial_manifest() {
    let dir = dir();
    let mut with_dir = operation("op-q1", LedgerStage::Restoring, "o1", "r1");
    with_dir.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("r1".to_string()),
        &snapshot(vec![with_dir])
      ),
      StartupDecision::RecoveryRequired { .. }
    ));

    let mut with_manifest = operation("op-q2", LedgerStage::Restoring, "o1", "r1");
    with_manifest.manifest = Some(vec![ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size: 128,
      sha256: "abc".to_string(),
    }]);
    assert!(matches!(
      decide_startup(
        dir.path(),
        &GenerationState::Value("o1".to_string()),
        &snapshot(vec![with_manifest])
      ),
      StartupDecision::RecoveryRequired { .. }
    ));
  }

  /// An unreadable ledger with unresolved restore files refuses before the
  /// live database is opened: a read can checkpoint and delete the WAL/SHM an
  /// unfinished quarantine pinned byte-for-byte. The documented degraded start
  /// (serve with restore disabled) remains for a directory with no such
  /// evidence.
  #[test]
  fn an_unreadable_ledger_with_unresolved_evidence_never_reads_the_live_database() {
    for artifact in [
      "rtwiki.restore-quarantine-1",
      super::super::staging::RESTORE_STAGING_FILENAME,
      super::super::file_ops::RESTORE_PARTIAL_FILENAME,
    ] {
      let dir = dir();
      let path = dir.path().join(artifact);
      if artifact.starts_with(super::super::leftovers::RESTORE_QUARANTINE_PREFIX) {
        std::fs::create_dir_all(&path).expect("quarantine dir");
      } else {
        std::fs::write(&path, b"artifact").expect("artifact file");
      }
      let decision = reconcile_startup_with(
        dir.path(),
        ControlLedgerRead::Unusable("corrupt".to_string()),
        |_| panic!("the live database must not be opened while unresolved files exist"),
      );
      assert!(
        matches!(decision, StartupDecision::FailClosed { .. }),
        "{artifact}: {decision:?}"
      );
    }

    // No unresolved evidence: the ledger is still never reset, but the
    // database may serve with restores disabled.
    let plain = dir();
    let decision = reconcile_startup_with(
      plain.path(),
      ControlLedgerRead::Unusable("corrupt".to_string()),
      |_| GenerationState::Baseline,
    );
    assert!(
      matches!(
        decision,
        StartupDecision::Proceed {
          restore_disabled: Some(_)
        }
      ),
      "{decision:?}"
    );
  }

  /// A missing ledger never authorizes opening the live database while
  /// unresolved restore files exist: a read can checkpoint and delete the
  /// WAL/SHM an unfinished quarantine pinned byte-for-byte.
  #[test]
  fn an_absent_ledger_with_unresolved_evidence_never_reads_the_live_database() {
    for artifact in [
      "rtwiki.restore-quarantine-1",
      super::super::staging::RESTORE_STAGING_FILENAME,
      super::super::file_ops::RESTORE_PARTIAL_FILENAME,
    ] {
      let dir = dir();
      let path = dir.path().join(artifact);
      if artifact.starts_with(super::super::leftovers::RESTORE_QUARANTINE_PREFIX) {
        std::fs::create_dir_all(&path).expect("quarantine dir");
      } else {
        std::fs::write(&path, b"artifact").expect("artifact file");
      }
      let decision = reconcile_startup_with(dir.path(), ControlLedgerRead::Absent, |_| {
        panic!("the live database must not be opened while unresolved files exist")
      });
      assert!(
        matches!(decision, StartupDecision::FailClosed { .. }),
        "{artifact}: {decision:?}"
      );
    }
  }

  /// A missing ledger with no restore files is still the fresh-install path:
  /// the matrix reads the live database and proceeds exactly as before.
  #[test]
  fn an_absent_ledger_without_artifacts_still_proceeds() {
    let dir = dir();
    let called = std::cell::Cell::new(false);
    let decision = reconcile_startup_with(dir.path(), ControlLedgerRead::Absent, |_| {
      called.set(true);
      GenerationState::Baseline
    });
    assert!(
      called.get(),
      "an ordinary fresh start reads the live database"
    );
    assert_eq!(
      decision,
      StartupDecision::Proceed {
        restore_disabled: None
      }
    );
  }

  /// A directory that cannot be inspected is uncertainty, not the absence of
  /// evidence: the guard refuses and never opens the live database.
  #[test]
  fn an_uninspectable_data_directory_is_treated_as_evidence() {
    let dir = dir();
    let not_a_directory = dir.path().join("not-a-directory");
    std::fs::write(&not_a_directory, b"a file where the data directory belongs").expect("blocker");
    let decision = reconcile_startup_with(&not_a_directory, ControlLedgerRead::Absent, |_| {
      panic!("the live database must not be opened when the restore files cannot be inspected")
    });
    assert!(
      matches!(decision, StartupDecision::FailClosed { .. }),
      "{decision:?}"
    );
  }
}
