use super::super::generation::GenerationState;
use super::super::ledger::{ControlLedgerRead, LedgerStage, RestoreOperationRecord};
use super::super::leftovers::{has_any_restore_artifacts, has_unresolved_restore_evidence};
use super::super::recovery::select_recovery_operation;
use super::{has_restore_evidence, main_generation, StartupDecision};
use std::path::Path;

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
pub(super) fn decide_unfinished_recovery(ledger: &ControlLedgerRead) -> Option<StartupDecision> {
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
pub(super) fn decide_unreadable_ledger_with_evidence(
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
