use super::super::candidate::resolve_backup_candidate;
use super::super::gate::{restore_gate, RestoreGate};
use super::super::ledger::{ControlLedger, LedgerStage, RestoreOperationRecord};
use super::super::types::{
  is_valid_pre_restore_filename, unique_pre_restore_path, RestoreFailure, RestoreOutcome,
};
use super::registry::{lock_registry, record_completed_status};
use super::state::{
  now_string, BeginRestoreError, RestoreOperation, RestoreSettlement, RestoreStage,
};
use crate::core::db::DbWorker;
use crate::features::backup::BackupGuard;
use crate::features::settings::repo::{read_generation_strict, GENERATION_BASELINE};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::{Mutex, PoisonError};

/// Durable acceptance for a restore that **already** owns admission and the
/// backup lease (or runs in a serialized test). Performs:
/// 1. candidate filename containment check, history-latch check, and ledger
///    open / duplicate / unresolved check in guarded blocking work;
/// 2. original generation `O` read through `worker.submit(...)` on `DbWorker`;
/// 3. durable `accepted` row write in guarded blocking work.
///
/// Every `spawn_blocking` call registers its `RestoreBlockingGuard` **before**
/// spawning and moves both the guard and any held `BackupGuard` into the
/// closure so async cancellation cannot drop the lease while `record_accepted`
/// is still running (`G2`, `S-2`).
pub async fn accept_restore_operation(
  gate: &RestoreGate,
  worker: &Arc<DbWorker>,
  data_dir: PathBuf,
  operation: &Arc<RestoreOperation>,
  candidate_filename: Option<String>,
) -> Result<RestoreOperationRecord, BeginRestoreError> {
  let mut no_lease = None;
  let planned_preserved_filename = unique_pre_restore_path(&data_dir, chrono::Utc::now())
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  accept_restore_operation_with_lease(
    gate,
    worker,
    data_dir,
    operation,
    candidate_filename,
    planned_preserved_filename,
    &mut no_lease,
  )
  .await
}

pub(crate) async fn accept_restore_operation_with_lease(
  gate: &RestoreGate,
  worker: &Arc<DbWorker>,
  data_dir: PathBuf,
  operation: &Arc<RestoreOperation>,
  candidate_filename: Option<String>,
  planned_preserved_filename: String,
  lease: &mut Option<BackupGuard>,
) -> Result<RestoreOperationRecord, BeginRestoreError> {
  if let Some(name) = &candidate_filename {
    if resolve_backup_candidate(&data_dir, name).is_err() {
      return Err(BeginRestoreError::InvalidCandidate {
        filename: name.clone(),
      });
    }
  }
  if !is_valid_pre_restore_filename(&planned_preserved_filename) {
    return Err(BeginRestoreError::HistoryUnavailable {
      detail: format!(
        "the planned preservation filename '{planned_preserved_filename}' does not match the pre-restore naming convention"
      ),
    });
  }
  if let Some(detail) = lock_registry().history_failure(&data_dir) {
    return Err(BeginRestoreError::HistoryUnavailable { detail });
  }

  let operation_id = operation.id().to_string();
  let check_dir = data_dir.clone();
  let check_id = operation_id.clone();
  // Pre-spawn blocking guard + lease handoff: neither can drop early on abort.
  let held = lease.take();
  let blocking = gate.begin_blocking();
  let (check_result, held) = tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    let result = (|| {
      let ledger = ControlLedger::open_existing(&check_dir)
        .map_err(|detail| BeginRestoreError::HistoryUnavailable { detail })?;
      match ledger.find(&check_id) {
        Ok(Some(_)) => {
          return Err(BeginRestoreError::Duplicate {
            operation_id: check_id.clone(),
          })
        }
        Ok(None) => {}
        Err(detail) => return Err(BeginRestoreError::HistoryUnavailable { detail }),
      }
      match ledger.newest_unresolved() {
        Ok(Some(active)) => {
          return Err(BeginRestoreError::Overlapping {
            operation_id: active.operation_id,
          })
        }
        Ok(None) => {}
        Err(detail) => return Err(BeginRestoreError::HistoryUnavailable { detail }),
      }
      Ok(ledger)
    })();
    (result, held)
  })
  .await
  .map_err(|err| BeginRestoreError::HistoryUnavailable {
    detail: format!("the restore acceptance check task failed: {err}"),
  })?;
  *lease = held;
  let ledger = check_result?;

  // `O` is read on the live DbWorker while admission and the lease are held.
  let original = worker
    .submit(|conn| Ok(read_generation_strict(conn)))
    .await
    .map_err(|err| BeginRestoreError::HistoryUnavailable {
      detail: format!("the restore generation cannot be read: {err}"),
    })?
    .map_err(|detail| BeginRestoreError::HistoryUnavailable { detail })?;
  let original = original.unwrap_or_else(|| GENERATION_BASELINE.to_string());

  if let Some(name) = &candidate_filename {
    operation.candidate(name);
  }
  let record = RestoreOperationRecord::accepted(
    operation_id,
    original,
    operation.target_generation().to_string(),
    candidate_filename,
    Some(planned_preserved_filename),
    &now_string(),
  );
  let record_for_write = record.clone();
  let op_id_for_unknown = operation.id().to_string();
  let held = lease.take();
  let blocking = gate.begin_blocking();
  let (write_result, held) = tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    let result = ledger
      .record_accepted(&record_for_write)
      .map_err(|err| BeginRestoreError::HistoryUnavailable { detail: err.0 });
    (result, held)
  })
  .await
  // Abnormal blocking-task completion leaves durability uncertain (`G-A1`):
  // never convert it into a definite refusal; callers must retain ownership
  // and route through the four-case ledger reconciliation.
  .map_err(|_| BeginRestoreError::AcceptanceUnknown {
    operation_id: op_id_for_unknown,
  })?;
  *lease = held;
  write_result?;

  Ok(record)
}

/// Maps an existing immutable terminal ledger record to its authoritative
/// `RestoreSettlement` (`G-A3`, `reconcile_interrupted_restore`).
pub(super) fn settlement_from_terminal_record(
  data_dir: &Path,
  record: &RestoreOperationRecord,
) -> RestoreSettlement {
  match record.stage {
    LedgerStage::Succeeded => RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: record
        .preserved_filename
        .as_deref()
        .map(|name| data_dir.join(name))
        .unwrap_or_else(|| data_dir.to_path_buf()),
      checkpoint_warning: record.detail.clone(),
    }),
    LedgerStage::NeedsRecovery => RestoreSettlement::NeedsRecovery {
      detail: record
        .detail
        .clone()
        .unwrap_or_else(|| "restore recorded needs recovery".to_string()),
    },
    _ => RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed {
      detail: record
        .detail
        .clone()
        .unwrap_or_else(|| "restore recorded failure".to_string()),
      reopen_error: None,
    })),
  }
}

/// The **single terminal writer** for native restore: persists `decided` into
/// the control ledger exactly once (or adopts an already-persisted immutable
/// terminal record, `G-A3`) and returns the **effective** settlement.
///
/// For gate-owned restores (`A-F3`, `G-A5`), this persists durably and returns
/// `effective` **without** storing it on `operation` or waking waiters: the
/// owner finishes worker promotion/closure, publishes `GatePhase`, drops the
/// backup lease, and calls `operation.complete(effective)` last (`G3`, `NF-8`).
pub async fn finish_restore_operation(
  operation: &Arc<RestoreOperation>,
  decided: RestoreSettlement,
) -> RestoreSettlement {
  finish_restore_operation_on(restore_gate(), operation, decided).await
}

#[cfg(test)]
static TERMINAL_WRITE_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

/// Test-only deterministic hook executed inside `finish_restore_operation_with_lease`'s
/// blocking closure right before `record_terminal` runs (`M2`).
#[cfg(test)]
pub(crate) fn install_terminal_write_hook(hook: impl FnOnce() + Send + 'static) {
  *TERMINAL_WRITE_HOOK
    .lock()
    .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(hook));
}

pub(crate) async fn finish_restore_operation_on(
  gate: &RestoreGate,
  operation: &Arc<RestoreOperation>,
  decided: RestoreSettlement,
) -> RestoreSettlement {
  let mut lease = None;
  finish_restore_operation_with_lease(gate, operation, decided, &mut lease).await
}

/// Single terminal writer that moves BOTH `RestoreBlockingGuard` and the
/// caller's `Option<BackupGuard>` into `spawn_blocking` (`C2`) so cancelling
/// the async task mid-write never drops the backup lease early.
///
/// For gate-owned restores (`H4`), this persists durably and returns the
/// effective settlement **without** storing it on `operation` yet: the caller
/// must finish worker promotion (`enable_serving`) or verified closure first,
/// then store and publish.
pub(crate) async fn finish_restore_operation_with_lease(
  gate: &RestoreGate,
  operation: &Arc<RestoreOperation>,
  decided: RestoreSettlement,
  lease: &mut Option<BackupGuard>,
) -> RestoreSettlement {
  let owned = gate.is_settlement_owned_by(operation);
  let data_dir = operation.data_dir.clone();
  if data_dir.as_os_str().is_empty() {
    if !owned {
      operation.store_effective(decided.clone());
    }
    return decided;
  }
  let operation_id = operation.id().to_string();
  let terminal = match decided.stage() {
    RestoreStage::Succeeded => LedgerStage::Succeeded,
    RestoreStage::NeedsRecovery => LedgerStage::NeedsRecovery,
    _ => LedgerStage::Failed,
  };
  let detail = match &decided {
    RestoreSettlement::NeedsRecovery { detail } => Some(detail.clone()),
    RestoreSettlement::Finished(RestoreOutcome::Err(failure)) => match failure {
      RestoreFailure::SwapFailed { detail, .. } => Some(detail.clone()),
      other => Some(other.kind().to_string()),
    },
    RestoreSettlement::Finished(RestoreOutcome::Ok {
      checkpoint_warning, ..
    }) => checkpoint_warning.clone(),
  };
  // Both blocking guard and backup lease move into the blocking closure (`C2`).
  let held = lease.take();
  let blocking = gate.begin_blocking();
  let result = tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    #[cfg(test)]
    if let Some(hook) = TERMINAL_WRITE_HOOK
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .take()
    {
      hook();
    }
    let write_res: Result<Option<RestoreSettlement>, String> = (|| {
      let ledger = ControlLedger::open_existing(&data_dir).map_err(|err| err.to_string())?;
      let existing = ledger
        .record_or_adopt_terminal(&operation_id, terminal, detail.as_deref(), &now_string())
        .map_err(|err| err.0)?;
      Ok(existing.map(|record| settlement_from_terminal_record(&data_dir, &record)))
    })();
    (write_res, held)
  })
  .await;

  let effective = match result {
    Ok((Ok(Some(adopted)), held)) => {
      *lease = held;
      adopted
    }
    Ok((Ok(None), held)) => {
      *lease = held;
      decided
    }
    Ok((Err(detail), held)) => {
      *lease = held;
      lock_registry().record_history_failure(operation.data_dir.clone(), detail.clone());
      RestoreSettlement::NeedsRecovery { detail }
    }
    Err(err) => {
      let detail = format!("the restore history write task failed: {err}");
      lock_registry().record_history_failure(operation.data_dir.clone(), detail.clone());
      RestoreSettlement::NeedsRecovery { detail }
    }
  };
  // Direct/test callers that do not own the gate finish here; gate-owned
  // restores defer `store_effective` until after worker promotion or verified
  // closure (`H4`).
  if !owned {
    operation.store_effective(effective.clone());
    record_completed_status(operation.snapshot());
  }
  effective
}
