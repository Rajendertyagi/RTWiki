use super::super::gate::{restore_gate, RestoreAdmission};
use super::super::ledger::{
  inspect_control_ledger, ControlLedgerRead, LedgerStage, RestoreOperationRecord,
};
use super::state::{
  JournalWorkerState, RestoreOperationStatus, RestoreOperationWireStatus, RestoreStage,
  RestoreStatusRead,
};
use crate::core::db::DbWorker;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::Semaphore;

const RETAINED_OPERATIONS: usize = 64;

/// Process-wide history latch and completed-history cache. The active restore
/// operation lives only on `RestoreGate` (`GateState`), never here.
#[derive(Default)]
pub(super) struct Registry {
  completed: VecDeque<RestoreOperationStatus>,
  /// Latches a ledger write failure per data directory in this process,
  /// matching `ledger::WRITE_FAILURES` so one corrupt/blocked ledger refuses
  /// further restores on that directory without poisoning unrelated ones.
  history_unavailable: Option<HashMap<PathBuf, String>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
  completed: VecDeque::new(),
  history_unavailable: None,
});

impl Registry {
  pub(super) fn history_failure(&self, data_dir: &Path) -> Option<String> {
    self
      .history_unavailable
      .as_ref()
      .and_then(|map| map.get(data_dir))
      .cloned()
  }

  pub(super) fn push_completed(&mut self, status: RestoreOperationStatus) {
    self
      .completed
      .retain(|existing| existing.operation_id != status.operation_id);
    self.completed.push_back(status);
    while self.completed.len() > RETAINED_OPERATIONS {
      self.completed.pop_front();
    }
  }

  pub(super) fn record_history_failure(&mut self, data_dir: PathBuf, detail: String) {
    log::error!(
      "{detail}; refusing further restores for this data directory until RTWiki restarts"
    );
    self
      .history_unavailable
      .get_or_insert_with(HashMap::new)
      .entry(data_dir)
      .or_insert(detail);
  }
}

pub(super) fn lock_registry() -> MutexGuard<'static, Registry> {
  REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Latches the startup decision that restores are disabled for `data_dir`
/// (row 6: the control ledger is unusable while the database may serve).
/// Admission refuses with [`BeginRestoreError::HistoryUnavailable`] from then
/// on, so the startup message is not the only signal.
pub fn disable_restores(data_dir: &Path, detail: String) {
  lock_registry().record_history_failure(data_dir.to_path_buf(), detail);
}

#[cfg(test)]
pub(crate) fn is_history_unavailable(data_dir: &Path) -> bool {
  lock_registry().history_failure(data_dir).is_some()
}

/// Records a completed snapshot in the bounded history cache.
pub(crate) fn record_completed_status(status: RestoreOperationStatus) {
  lock_registry().push_completed(status);
}

/// Returns the completed terminal status for an exact `operation_id` recorded
/// in this process, if any. Synchronous and independent of `RestoreGate`
/// admission so the desktop shell can latch the exact restore that triggered
/// `StopServer` without spawning a SQLite read.
pub fn completed_restore_status(operation_id: &str) -> Option<RestoreOperationWireStatus> {
  lock_registry()
    .completed
    .iter()
    .find(|status| status.operation_id == operation_id)
    .map(RestoreOperationWireStatus::from)
}

pub fn live_restore_status(requested_id: Option<&str>) -> Option<RestoreOperationStatus> {
  if let Some(active) = restore_gate().active_operation() {
    if requested_id.is_none_or(|id| id == active.id()) {
      return Some(active.snapshot());
    }
  }
  let requested_id = requested_id?;
  lock_registry()
    .completed
    .iter()
    .find(|status| status.operation_id == requested_id)
    .cloned()
}

/// A status view built from the durable control ledger.
pub fn ledger_restore_status(
  data_dir: &Path,
  requested_id: Option<&str>,
) -> Option<RestoreOperationStatus> {
  match inspect_control_ledger(data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      let record = if let Some(id) = requested_id {
        snapshot.find(id).cloned()
      } else {
        snapshot.newest_unresolved().cloned()
      }?;
      if let Some(id) = requested_id {
        if record.operation_id != id {
          return None;
        }
      }
      Some(restore_status_from_record(record))
    }
    _ => None,
  }
}

fn history_failure_for(data_dir: &Path) -> Option<String> {
  lock_registry().history_failure(data_dir)
}

fn status_read_semaphore() -> Arc<Semaphore> {
  static STATUS_READ_SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
  STATUS_READ_SEMAPHORE
    .get_or_init(|| Arc::new(Semaphore::new(1)))
    .clone()
}

fn valid_restore_operation_id(id: &str) -> bool {
  let len = id.len();
  (1..=128).contains(&len)
}

pub fn admission_restore_ready(data_dir: &Path, db: &DbWorker, shutdown_in_progress: bool) -> bool {
  if shutdown_in_progress {
    return false;
  }
  if data_dir.as_os_str().is_empty() {
    return false;
  }
  if db.is_shutdown() {
    return false;
  }
  let gate = restore_gate();
  if gate.admission() != RestoreAdmission::Running {
    return false;
  }
  if gate.active_operation().is_some() || gate.is_restore_in_progress() {
    return false;
  }
  if history_failure_for(data_dir).is_some() {
    return false;
  }
  let ledger_path = super::super::ledger::control_ledger_path(data_dir);
  super::super::ledger::latched_write_failure(&ledger_path).is_none()
}

fn matching_completed(requested_id: Option<&str>) -> Option<RestoreOperationStatus> {
  let requested_id = requested_id?;
  let registry = lock_registry();
  registry
    .completed
    .iter()
    .find(|op| op.operation_id == requested_id)
    .cloned()
}

#[cfg(test)]
static STATUS_READ_TEST_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
pub(super) fn install_status_read_test_hook(hook: Box<dyn FnOnce() + Send>) {
  *STATUS_READ_TEST_HOOK
    .lock()
    .unwrap_or_else(PoisonError::into_inner) = Some(hook);
}

#[cfg(test)]
pub(super) fn status_read_semaphore_is_busy() -> bool {
  status_read_semaphore().try_acquire_owned().is_err()
}

pub async fn read_restore_status_bounded<F>(
  data_dir: &Path,
  requested_id: Option<&str>,
  compute_restore_ready: F,
  fallback_terminal: Option<RestoreOperationWireStatus>,
) -> RestoreStatusRead
where
  F: FnOnce() -> bool,
{
  read_restore_status_bounded_until(
    data_dir,
    requested_id,
    compute_restore_ready,
    fallback_terminal,
    tokio::time::sleep(Duration::from_secs(5)),
  )
  .await
}

pub(super) async fn read_restore_status_bounded_until<F, D>(
  data_dir: &Path,
  requested_id: Option<&str>,
  compute_restore_ready: F,
  fallback_terminal: Option<RestoreOperationWireStatus>,
  deadline: D,
) -> RestoreStatusRead
where
  F: FnOnce() -> bool,
  D: std::future::Future<Output = ()>,
{
  if requested_id.is_some_and(|id| !valid_restore_operation_id(id)) {
    return RestoreStatusRead::NotFound {
      restore_ready: false,
    };
  }

  let active = restore_gate().active_operation();
  if let Some(op) = active.as_ref() {
    let status = op.snapshot();
    let matches = requested_id
      .map(|id| id == status.operation_id)
      .unwrap_or(true);
    if matches {
      let restore_ready = compute_restore_ready();
      return RestoreStatusRead::Found {
        operation: RestoreOperationWireStatus::from(&status),
        restore_ready,
      };
    }
  }

  if let Some(latched) = fallback_terminal {
    let matches = requested_id
      .map(|id| id == latched.operation_id)
      .unwrap_or(true);
    if matches {
      return RestoreStatusRead::Found {
        operation: latched,
        restore_ready: false,
      };
    }
  }

  let Some(blocking) = restore_gate().try_begin_blocking() else {
    if let Some(op) = matching_completed(requested_id) {
      return RestoreStatusRead::Found {
        operation: RestoreOperationWireStatus::from(&op),
        restore_ready: false,
      };
    }
    return RestoreStatusRead::Unavailable {
      detail: "restore status is unavailable during shutdown".to_string(),
    };
  };

  let permit = match status_read_semaphore().try_acquire_owned() {
    Ok(permit) => permit,
    Err(_) => {
      drop(blocking);
      return RestoreStatusRead::Unavailable {
        detail: "restore status is unavailable because another read is in progress".to_string(),
      };
    }
  };

  let data_dir_owned = data_dir.to_path_buf();
  let requested_owned = requested_id.map(str::to_owned);
  let blocking_task = tokio::task::spawn_blocking(move || {
    let _permit = permit;
    let _blocking = blocking;
    #[cfg(test)]
    if let Some(hook) = STATUS_READ_TEST_HOOK
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .take()
    {
      hook();
    }
    let read = inspect_control_ledger(&data_dir_owned);
    (requested_owned, read)
  });
  let read = tokio::select! {
    res = blocking_task => Ok(res),
    _ = deadline => Err(()),
  };

  let (requested_owned, ledger_read) = match read {
    Ok(Ok(result)) => result,
    Ok(Err(err)) => {
      return RestoreStatusRead::Unavailable {
        detail: format!("restore status read failed: {err}"),
      }
    }
    Err(()) => {
      return RestoreStatusRead::Unavailable {
        detail: "restore status read timed out".to_string(),
      }
    }
  };

  let requested_id = requested_owned.as_deref();
  match ledger_read {
    ControlLedgerRead::Absent => {
      if let Some(id) = requested_id {
        if let Some(op) = matching_completed(Some(id)) {
          let restore_ready = compute_restore_ready();
          return RestoreStatusRead::Found {
            operation: RestoreOperationWireStatus::from(&op),
            restore_ready,
          };
        }
      }
      let restore_ready = compute_restore_ready();
      RestoreStatusRead::NotFound { restore_ready }
    }
    ControlLedgerRead::Ready(snapshot) => {
      let restore_ready = compute_restore_ready() && snapshot.newest_unresolved().is_none();
      if let Some(id) = requested_id {
        if let Some(record) = snapshot.find(id).cloned() {
          let mut status = restore_status_from_record(record);
          if let Some(completed) = matching_completed(Some(id)) {
            if completed.stage == status.stage
              && completed.worker_state != JournalWorkerState::Unknown
            {
              status.worker_state = completed.worker_state;
            }
          }
          return RestoreStatusRead::Found {
            operation: RestoreOperationWireStatus::from(&status),
            restore_ready,
          };
        }
        if let Some(op) = matching_completed(Some(id)) {
          return RestoreStatusRead::Found {
            operation: RestoreOperationWireStatus::from(&op),
            restore_ready,
          };
        }
        return RestoreStatusRead::NotFound { restore_ready };
      }
      match snapshot.newest_unresolved().cloned() {
        Some(record) => RestoreStatusRead::Found {
          operation: RestoreOperationWireStatus::from(&restore_status_from_record(record)),
          restore_ready,
        },
        None => RestoreStatusRead::NotFound { restore_ready },
      }
    }
    ControlLedgerRead::Uninitialized(detail) | ControlLedgerRead::Unusable(detail) => {
      if let Some(id) = requested_id {
        if let Some(op) = matching_completed(Some(id)) {
          return RestoreStatusRead::Found {
            operation: RestoreOperationWireStatus::from(&op),
            restore_ready: false,
          };
        }
      }
      RestoreStatusRead::Unavailable { detail }
    }
  }
}

pub(super) fn restore_status_from_record(record: RestoreOperationRecord) -> RestoreOperationStatus {
  let stage = match record.stage {
    LedgerStage::Accepted | LedgerStage::Staged => RestoreStage::Accepted,
    LedgerStage::Preserving => RestoreStage::PreservingLiveDatabase,
    LedgerStage::Restoring | LedgerStage::Verifying => RestoreStage::CopyingCandidate,
    LedgerStage::Succeeded => RestoreStage::Succeeded,
    LedgerStage::Failed => RestoreStage::Failed,
    LedgerStage::NeedsRecovery => RestoreStage::NeedsRecovery,
  };
  RestoreOperationStatus {
    operation_id: record.operation_id,
    stage,
    candidate_filename: record.candidate_filename,
    pre_restore_filename: record.preserved_filename,
    worker_state: JournalWorkerState::Unknown,
    updated_at: Some(record.updated_at),
    detail: record.detail,
    settlement: None,
  }
}
