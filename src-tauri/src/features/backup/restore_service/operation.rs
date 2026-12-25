//! The observable restore operation: stage machine, in-memory supervisor
//! handle, and the durable control-ledger record (ADR-061).
//!
//! The control ledger (`data/restore-control.sqlite`) is the single durable
//! operation record for both the legacy swap path and the native restore path.
//! The JSON journal/operations files are not used. A restore that has not been
//! activated in the route still records through this same ledger so there is no
//! second record system.

use super::candidate::resolve_backup_candidate;
use super::gate::{restore_gate, RestoreAdmission, RestoreGate};
use super::generation::read_generation_file;
use super::ledger::{
  inspect_control_ledger, ControlLedger, ControlLedgerRead, LedgerStage, RestoreOperationRecord,
};
use super::types::{RestoreFailure, RestoreOutcome, RESTORE_FENCED_CLOSE_DEADLINE};
use crate::core::config::DATABASE_FILENAME;
use crate::core::db::DbWorker;
use crate::features::backup::{backup_gate, BackupGuard};
use crate::features::settings::repo::{
  new_generation, read_generation_strict, GENERATION_BASELINE,
};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::Notify;

/// The observable stage of one restore operation. Its serde name (snake_case)
/// is the one representation, shared by the status API and in-memory state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreStage {
  /// The request was admitted and the operation created.
  Accepted,
  /// The candidate is being staged and validated.
  Validating,
  /// Waiting for the backup lease / a running VACUUM.
  WaitingForBackup,
  /// The database worker is being closed.
  ClosingDatabase,
  /// The live database (and its sidecars) are being moved aside.
  PreservingLiveDatabase,
  /// The validated candidate is being copied onto the live path.
  CopyingCandidate,
  /// The copy is complete; the operation is finishing.
  Committing,
  /// Terminal: the restore completed.
  Succeeded,
  /// Terminal: the previous database is being put back.
  RollingBack,
  /// Terminal: the restore failed but left a settled database.
  Failed,
  /// Terminal: the files may be inconsistent and must be recovered before
  /// RTWiki serves again.
  NeedsRecovery,
}

impl RestoreStage {
  pub const fn is_terminal(self) -> bool {
    matches!(self, Self::Succeeded | Self::Failed | Self::NeedsRecovery)
  }

  /// True when the live database may already have been moved, replaced or
  /// rolled back. A panic at or after this point is settled fail-closed; a
  /// panic before it is a normal failure.
  pub const fn may_have_changed_files(self) -> bool {
    matches!(
      self,
      Self::PreservingLiveDatabase
        | Self::CopyingCandidate
        | Self::Committing
        | Self::RollingBack
        | Self::NeedsRecovery
    )
  }

  fn ledger_stage(self) -> LedgerStage {
    match self {
      Self::Accepted => LedgerStage::Accepted,
      Self::Validating | Self::WaitingForBackup | Self::ClosingDatabase => LedgerStage::Accepted,
      Self::PreservingLiveDatabase => LedgerStage::Preserving,
      Self::CopyingCandidate | Self::Committing | Self::RollingBack => LedgerStage::Restoring,
      Self::Succeeded => LedgerStage::Succeeded,
      Self::Failed => LedgerStage::Failed,
      Self::NeedsRecovery => LedgerStage::NeedsRecovery,
    }
  }
}

impl std::fmt::Display for RestoreStage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let value = serde_json::to_value(self).map_err(|_| std::fmt::Error)?;
    f.write_str(value.as_str().unwrap_or("unknown"))
  }
}

/// The SQLite worker's state as recorded for the status API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JournalWorkerState {
  Open,
  Closed,
  Reopened,
  Unknown,
}

/// The supervisor's terminal record for one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreSettlement {
  /// The restore finished with its ordinary outcome (success or failure).
  Finished(RestoreOutcome),
  /// The restore task ended abnormally after the files may have changed. The
  /// live database was not proven usable, so it is left closed and the
  /// recovery copies are preserved; restart RTWiki to recover.
  NeedsRecovery { detail: String },
}

impl RestoreSettlement {
  pub fn is_ok(&self) -> bool {
    matches!(self, Self::Finished(RestoreOutcome::Ok { .. }))
  }

  pub fn stage(&self) -> RestoreStage {
    match self {
      Self::Finished(RestoreOutcome::Ok { .. }) => RestoreStage::Succeeded,
      Self::Finished(RestoreOutcome::Err(_)) => RestoreStage::Failed,
      Self::NeedsRecovery { .. } => RestoreStage::NeedsRecovery,
    }
  }
}

struct OperationState {
  stage: RestoreStage,
  candidate_filename: Option<String>,
  pre_restore_filename: Option<String>,
  worker_state: JournalWorkerState,
  settlement: Option<RestoreSettlement>,
}

/// One observable restore operation. The supervisor owns it, the restore task
/// reports stages into it, and the route waits on [`wait`](Self::wait) for the
/// terminal settlement.
///
/// Durable state is the control ledger. The in-memory state exists so the live
/// process can answer status and join the supervisor.
pub struct RestoreOperation {
  id: String,
  /// Unique per-attempt restore generation identity (`H2`). Persisted as
  /// `restored_generation` at durable acceptance so reconciliation can prove
  /// whether a ledger row with the same `operation_id` belongs to THIS attempt
  /// or an earlier one.
  target_generation: String,
  data_dir: PathBuf,
  state: Mutex<OperationState>,
  settled: Notify,
}

impl RestoreOperation {
  pub fn new(data_dir: PathBuf) -> std::sync::Arc<Self> {
    let id = uuid::Uuid::new_v4().to_string();
    let op = Self::with_id(data_dir.clone(), id.clone());
    // Best-effort durable acceptance for direct/test callers. The route uses
    // begin_restore_operation, which records acceptance as the single source.
    if !data_dir.as_os_str().is_empty() {
      if let Ok(ledger) = ControlLedger::open(&data_dir) {
        let original =
          read_original_generation(&data_dir).unwrap_or_else(|_| GENERATION_BASELINE.to_string());
        let record = RestoreOperationRecord::accepted(
          id,
          original,
          op.target_generation().to_string(),
          None,
          &now_string(),
        );
        let _ = ledger.record_accepted(&record);
      }
    }
    op
  }

  pub fn with_id(data_dir: PathBuf, id: String) -> std::sync::Arc<Self> {
    std::sync::Arc::new(Self {
      id,
      target_generation: new_generation(),
      data_dir,
      state: Mutex::new(OperationState {
        stage: RestoreStage::Accepted,
        candidate_filename: None,
        pre_restore_filename: None,
        worker_state: JournalWorkerState::Unknown,
        settlement: None,
      }),
      settled: Notify::new(),
    })
  }

  pub fn id(&self) -> &str {
    &self.id
  }

  pub fn target_generation(&self) -> &str {
    &self.target_generation
  }

  fn lock(&self) -> MutexGuard<'_, OperationState> {
    self.state.lock().unwrap_or_else(PoisonError::into_inner)
  }

  pub fn stage(&self) -> RestoreStage {
    self.lock().stage
  }

  pub fn settlement(&self) -> Option<RestoreSettlement> {
    self.lock().settlement.clone()
  }

  /// Moves to `stage` and records it in the control ledger. A persistence
  /// failure is returned: for a stage that precedes a destructive step the
  /// caller must stop instead of moving files it could not record.
  pub fn enter(&self, stage: RestoreStage) -> Result<(), String> {
    self.lock().stage = stage;
    self.persist(stage, None)
  }

  /// [`enter`](Self::enter) for a stage whose loss only costs detail: the
  /// failure is logged, never fatal.
  pub fn note(&self, stage: RestoreStage) {
    if let Err(err) = self.enter(stage) {
      log::warn!("{err} (operation {}, stage {stage})", self.id);
    }
  }

  /// Updates in-memory stage only (used when the durable record is owned by the
  /// native pipeline's ledger writes).
  pub fn note_local(&self, stage: RestoreStage) {
    self.lock().stage = stage;
  }

  pub fn candidate(&self, filename: &str) {
    self.lock().candidate_filename = Some(filename.to_string());
  }

  /// Records the preserved database's filename (never a path). For the ledger
  /// this is informational until the native pipeline records the full manifest;
  /// the in-memory record is still updated so status and tests see it.
  pub fn pre_restore(&self, path: &Path) -> Result<(), String> {
    self.lock().pre_restore_filename = path
      .file_name()
      .map(|name| name.to_string_lossy().into_owned());
    Ok(())
  }

  /// Records the exact identity of the preserved pre-restore artifact in the
  /// control ledger. The retired legacy swap calls it after moving the files
  /// aside, so its history satisfies the same contract as the native pipeline:
  /// a success always carries the preserved identity recovery restores from.
  pub fn record_preserved_identity(&self, sha256: &str, size: u64) -> Result<(), String> {
    if self.data_dir.as_os_str().is_empty() {
      return Ok(());
    }
    let filename = self
      .lock()
      .pre_restore_filename
      .clone()
      .ok_or_else(|| "the preserved database name was not recorded".to_string())?;
    let ledger = ControlLedger::open_existing(&self.data_dir)
      .map_err(|err| format!("the restore control ledger could not be opened: {err}"))?;
    ledger
      .record_preservation(&self.id, &filename, sha256, size, &now_string())
      .map_err(|err| {
        format!(
          "the preserved database identity could not be recorded: {}",
          err.0
        )
      })
  }

  pub fn worker_state(&self, worker_state: JournalWorkerState) {
    self.lock().worker_state = worker_state;
  }

  pub fn settle(&self, settlement: RestoreSettlement) {
    self.settle_silent(settlement);
    self.settled.notify_waiters();
  }

  /// Records the terminal settlement without waking [`wait`](Self::wait) yet.
  /// Legacy callers only; native settlement uses [`Self::store_effective`]
  /// inside `finish_restore_operation` and [`Self::complete`] once at the end.
  pub fn settle_silent(&self, settlement: RestoreSettlement) {
    let mut state = self.lock();
    if state.settlement.is_some() {
      return;
    }
    state.stage = settlement.stage();
    state.settlement = Some(settlement);
  }

  /// Stores the **effective** settlement in memory without notifying. Unlike
  /// `settle_silent`, this always overwrites an earlier optimistic value so a
  /// failed terminal write can never leave an optimistic outcome visible.
  pub(crate) fn store_effective(&self, effective: RestoreSettlement) {
    let mut state = self.lock();
    state.stage = effective.stage();
    state.settlement = Some(effective);
  }

  /// Builds a status snapshot with the finalized `settlement` applied so
  /// `RestoreGate` can record `REGISTRY.completed` at gate release without
  /// making `operation.settlement()` or `operation.wait()` observable before
  /// `complete()` runs last (`A-F3`).
  pub(crate) fn snapshot_with_settlement(
    &self,
    settlement: RestoreSettlement,
  ) -> RestoreOperationStatus {
    let mut snapshot = self.snapshot();
    snapshot.stage = settlement.stage();
    snapshot.settlement = Some(settlement);
    snapshot
  }

  pub async fn wait(&self) -> RestoreSettlement {
    loop {
      let notified = self.settled.notified();
      tokio::pin!(notified);
      notified.as_mut().enable();
      if let Some(settlement) = self.settlement() {
        return settlement;
      }
      notified.await;
    }
  }

  fn persist(&self, stage: RestoreStage, detail: Option<&str>) -> Result<(), String> {
    if self.data_dir.as_os_str().is_empty() {
      return Ok(());
    }
    let ledger_stage = stage.ledger_stage();
    // Acceptance and terminal rows are never written through stage notes.
    if ledger_stage == LedgerStage::Accepted || ledger_stage.is_settled() {
      return Ok(());
    }
    let ledger = ControlLedger::open_existing(&self.data_dir)
      .map_err(|err| format!("the restore control ledger could not be opened: {err}"))?;
    let changed = ledger
      .update_stage(&self.id, ledger_stage, detail, &now_string())
      .map_err(|err| format!("the restore control stage could not be recorded: {}", err.0))?;
    if !changed {
      return Err(
        "the restore control record is missing; refusing to continue without a durable record"
          .to_string(),
      );
    }
    Ok(())
  }

  /// Stores the **effective** settlement first and only then wakes
  /// [`wait`](Self::wait) (`NF-8`). Called once, last, by the restore owner.
  pub fn complete(&self, effective: RestoreSettlement) {
    self.store_effective(effective);
    self.settled.notify_waiters();
  }
}

impl std::fmt::Debug for RestoreOperation {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("RestoreOperation")
      .field("id", &self.id)
      .field("stage", &self.stage())
      .finish_non_exhaustive()
  }
}

fn now_string() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// Operation status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOperationStatus {
  pub operation_id: String,
  pub stage: RestoreStage,
  pub candidate_filename: Option<String>,
  pub pre_restore_filename: Option<String>,
  pub worker_state: JournalWorkerState,
  pub updated_at: Option<String>,
  pub settlement: Option<RestoreSettlement>,
}

impl RestoreOperationStatus {
  pub fn state(&self) -> &'static str {
    match self.stage {
      RestoreStage::Accepted => "starting",
      RestoreStage::Succeeded => "succeeded",
      RestoreStage::Failed => "failed",
      RestoreStage::NeedsRecovery => "outcome-unknown",
      _ => "running",
    }
  }
}

impl RestoreOperation {
  pub fn snapshot(&self) -> RestoreOperationStatus {
    let state = self.lock();
    RestoreOperationStatus {
      operation_id: self.id.clone(),
      stage: state.stage,
      candidate_filename: state.candidate_filename.clone(),
      pre_restore_filename: state.pre_restore_filename.clone(),
      worker_state: state.worker_state,
      updated_at: None,
      settlement: state.settlement.clone(),
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginRestoreError {
  Overlapping {
    operation_id: String,
  },
  Duplicate {
    operation_id: String,
  },
  AdmissionClosed,
  /// The gate's handle slot already holds a live restore task's handle: the
  /// request is refused immediately (409 `restore-in-progress`) and nothing is
  /// spawned - restores never queue (`NF-1`, `NEW-1`).
  RestoreStillRunning,
  /// The requested backup filename cannot name a file inside `backups/` (a
  /// path separator, an NTFS alternate data stream, `.`/`..`). It is refused
  /// before any durable record is written.
  InvalidCandidate {
    filename: String,
  },
  HistoryUnavailable {
    detail: String,
  },
  /// The acceptance reply channel closed before confirming refusal or 202
  /// (`H3`). Durable acceptance may already have committed; callers must
  /// reconcile status by `operation_id` rather than treating this as a 409
  /// non-acceptance refusal.
  AcceptanceUnknown {
    operation_id: String,
  },
}

const RETAINED_OPERATIONS: usize = 64;

/// Process-wide history latch and completed-history cache. The active restore
/// operation lives only on `RestoreGate` (`GateState`), never here.
#[derive(Default)]
struct Registry {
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
  fn history_failure(&self, data_dir: &Path) -> Option<String> {
    self
      .history_unavailable
      .as_ref()
      .and_then(|map| map.get(data_dir))
      .cloned()
  }

  fn push_completed(&mut self, status: RestoreOperationStatus) {
    self.completed.push_back(status);
    while self.completed.len() > RETAINED_OPERATIONS {
      self.completed.pop_front();
    }
  }

  fn record_history_failure(&mut self, data_dir: PathBuf, detail: String) {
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

fn lock_registry() -> MutexGuard<'static, Registry> {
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

fn read_original_generation(data_dir: &Path) -> Result<String, String> {
  match read_generation_file(&data_dir.join(DATABASE_FILENAME)) {
    super::generation::GenerationState::Value(value) => Ok(value),
    super::generation::GenerationState::Baseline => Ok(GENERATION_BASELINE.to_string()),
    super::generation::GenerationState::Absent => {
      Err("the live database is missing; cannot read its generation".to_string())
    }
    super::generation::GenerationState::Unreadable(detail) => Err(format!(
      "the live database generation could not be read: {detail}"
    )),
  }
}

/// Legacy-only entry point retained for `perform.rs` integration tests until
/// Activation Cleanup deletes the legacy filesystem swap. Production native
/// restore calls [`accept_restore_operation`] directly while holding admission
/// and the backup lease inside its one gate-registered restore task.
pub async fn begin_restore_operation(
  worker: Arc<DbWorker>,
  data_dir: PathBuf,
  requested_id: Option<String>,
) -> Result<Arc<RestoreOperation>, BeginRestoreError> {
  begin_restore_operation_with_candidate(worker, data_dir, requested_id, None).await
}

/// [`begin_restore_operation`] that also records the candidate filename in the
/// durable acceptance record. Tracks the operation on `RestoreGate`.
///
/// Legacy-only: these tests deliberately hold the DB worker thread with a
/// settings job while creating an operation, so legacy acceptance reads `O`
/// from the live file rather than through `worker.submit(...)`. Production
/// native acceptance (`accept_restore_operation`) always reads `O` via
/// `DbWorker` under admission and the backup lease.
pub async fn begin_restore_operation_with_candidate(
  _worker: Arc<DbWorker>,
  data_dir: PathBuf,
  requested_id: Option<String>,
  candidate_filename: Option<String>,
) -> Result<Arc<RestoreOperation>, BeginRestoreError> {
  if restore_gate().admission() != RestoreAdmission::Running {
    return Err(BeginRestoreError::AdmissionClosed);
  }
  if let Some(active) = restore_gate().active_operation() {
    return Err(BeginRestoreError::Overlapping {
      operation_id: active.id().to_string(),
    });
  }
  let operation_id = requested_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
  let operation = RestoreOperation::with_id(data_dir.clone(), operation_id.clone());
  let read_dir = data_dir.clone();
  let candidate = candidate_filename.clone();
  let blocking = restore_gate().begin_blocking();
  tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    legacy_begin_restore_operation_blocking(&read_dir, &operation_id, candidate)
  })
  .await
  .map_err(|err| BeginRestoreError::HistoryUnavailable {
    detail: format!("the legacy restore admission task failed: {err}"),
  })??;
  restore_gate().track_legacy_operation(Arc::clone(&operation));
  Ok(operation)
}

fn legacy_begin_restore_operation_blocking(
  data_dir: &Path,
  operation_id: &str,
  candidate_filename: Option<String>,
) -> Result<(), BeginRestoreError> {
  if let Some(name) = &candidate_filename {
    if resolve_backup_candidate(data_dir, name).is_err() {
      return Err(BeginRestoreError::InvalidCandidate {
        filename: name.clone(),
      });
    }
  }
  if let Some(detail) = lock_registry().history_failure(data_dir) {
    return Err(BeginRestoreError::HistoryUnavailable { detail });
  }
  let ledger = ControlLedger::open_existing(data_dir)
    .map_err(|detail| BeginRestoreError::HistoryUnavailable { detail })?;
  match ledger.find(operation_id) {
    Ok(Some(_)) => {
      return Err(BeginRestoreError::Duplicate {
        operation_id: operation_id.to_string(),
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
  let original = read_original_generation(data_dir)
    .map_err(|detail| BeginRestoreError::HistoryUnavailable { detail })?;
  let record = RestoreOperationRecord::accepted(
    operation_id.to_string(),
    original,
    new_generation(),
    candidate_filename,
    &now_string(),
  );
  ledger
    .record_accepted(&record)
    .map_err(|err| BeginRestoreError::HistoryUnavailable { detail: err.0 })?;
  Ok(())
}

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
#[cfg(test)]
pub(crate) async fn accept_restore_operation(
  gate: &RestoreGate,
  worker: &Arc<DbWorker>,
  data_dir: PathBuf,
  operation: &Arc<RestoreOperation>,
  candidate_filename: Option<String>,
) -> Result<RestoreOperationRecord, BeginRestoreError> {
  let mut no_lease = None;
  accept_restore_operation_with_lease(
    gate,
    worker,
    data_dir,
    operation,
    candidate_filename,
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
  lease: &mut Option<BackupGuard>,
) -> Result<RestoreOperationRecord, BeginRestoreError> {
  if let Some(name) = &candidate_filename {
    if resolve_backup_candidate(&data_dir, name).is_err() {
      return Err(BeginRestoreError::InvalidCandidate {
        filename: name.clone(),
      });
    }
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
fn settlement_from_terminal_record(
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
  // Legacy/non-owned callers finish here; gate-owned restores defer
  // `store_effective` until after worker promotion or verified closure (`H4`).
  if !owned {
    operation.store_effective(effective.clone());
    gate.clear_legacy_operation(operation);
    record_completed_status(operation.snapshot());
  }
  effective
}

/// Four-case panic/cancellation reconciliation after the restore task's
/// `JoinHandle` ended with `is_panic()` / `is_cancelled()`. Called by the gate's
/// shutdown barrier (and callable directly by Group C's shutdown owner).
///
/// First awaits all outstanding restore blocking work (`wait_blocking_idle`),
/// then acquires the backup lease (`C2`) so conflicting backups remain excluded
/// throughout abnormal reconciliation. Proves attempt ownership via
/// `(operation_id, target_generation)` (`H2`), fences and verifies worker
/// closure on all non-pre-acceptance cases including unreadable ledger (`H1`),
/// and retains `settlement_owned` if the worker fails to confirm closure.
pub async fn reconcile_interrupted_restore(
  gate: &RestoreGate,
  operation: &Arc<RestoreOperation>,
  worker: Option<&Arc<DbWorker>>,
) -> RestoreSettlement {
  // Serialize concurrent reconcilers; RAII guard releases on cancel so a
  // timed-out attempt can never strand the lock. Revalidate ownership after
  // acquiring the mutex and again after waiting for blocking work (`R2`) so a
  // stale reconciler can never affect a newer restore operation.
  let _reconcile_guard = gate.reconcile_mutex().lock().await;
  if !gate.is_settlement_owned_by(operation) {
    return operation
      .settlement()
      .unwrap_or(RestoreSettlement::Finished(RestoreOutcome::Err(
        RestoreFailure::AdmissionClosed,
      )));
  }
  gate.wait_blocking_idle().await;
  if !gate.is_settlement_owned_by(operation) {
    return operation
      .settlement()
      .unwrap_or(RestoreSettlement::Finished(RestoreOutcome::Err(
        RestoreFailure::AdmissionClosed,
      )));
  }

  let gate_end = tokio::time::Instant::now() + RESTORE_FENCED_CLOSE_DEADLINE;
  let owners_idle = backup_gate()
    .wait_owners_idle(gate_end.saturating_duration_since(tokio::time::Instant::now()))
    .await;
  let acquired_lease = if owners_idle {
    backup_gate()
      .lock_after_interrupt(gate_end.saturating_duration_since(tokio::time::Instant::now()))
      .await
  } else {
    None
  };
  let vacuum_idle = if acquired_lease.is_some() {
    backup_gate()
      .wait_vacuum_idle(gate_end.saturating_duration_since(tokio::time::Instant::now()))
      .await
  } else {
    false
  };
  let (Some(acquired_lease), true) = (acquired_lease, vacuum_idle) else {
    // Conflicting backup still owns work or holds the lease: keep
    // `settlement_owned = true` so shutdown stays pending and retries
    // reconciliation (`C2`).
    return RestoreSettlement::NeedsRecovery {
      detail: "the backup lease could not be acquired during restore reconciliation".to_string(),
    };
  };
  let mut lease = Some(acquired_lease);

  let data_dir = operation.data_dir.clone();
  let operation_id = operation.id().to_string();
  let read_dir = data_dir.clone();
  let held = lease.take();
  let blocking = gate.begin_blocking();
  let ledger_read = tokio::task::spawn_blocking(move || {
    let _guard = blocking;
    let res = ControlLedger::open_existing(&read_dir).and_then(|ledger| ledger.find(&operation_id));
    (res, held)
  })
  .await;
  let ledger_read: Result<Option<RestoreOperationRecord>, String> = match ledger_read {
    Ok((Ok(found), held)) => {
      lease = held;
      Ok(found)
    }
    Ok((Err(detail), held)) => {
      lease = held;
      Err(detail)
    }
    Err(join) => {
      // Abnormal blocking-task completion dropped the backup lease: never
      // close or release settlement ownership without confirmed lease
      // ownership; keep `settlement_owned = true` for retry.
      return RestoreSettlement::NeedsRecovery {
        detail: format!("the ledger reconciliation read task failed: {join}"),
      };
    }
  };

  match ledger_read {
    Err(detail) => {
      // Case (4): unreadable ledger -> fence & verify worker closure (`H1`),
      // latch history_unavailable, write nothing.
      disable_restores(&data_dir, detail.clone());
      let effective = RestoreSettlement::NeedsRecovery { detail };
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return effective;
        }
      }
      gate.release_to_idle(Some(effective.clone()), Some(operation));
      drop(lease);
      operation.complete(effective.clone());
      effective
    }
    Ok(Some(record)) if record.restored_generation != operation.target_generation() => {
      // `H2`: ledger row belongs to a different (earlier) attempt with the
      // same request `operation_id`. Treat THIS attempt as never accepted:
      // never adopt or mutate the earlier attempt's durable record.
      let cancelled =
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed));
      gate.release_to_idle(None, Some(operation));
      drop(lease);
      operation.complete(cancelled.clone());
      cancelled
    }
    Ok(Some(record)) if record.stage.is_settled() || record.stage == LedgerStage::NeedsRecovery => {
      // Case (2): existing terminal record for THIS attempt -> adopt without writing.
      let settlement = settlement_from_terminal_record(&data_dir, &record);
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return settlement;
        }
      }
      gate.release_to_idle(Some(settlement.clone()), Some(operation));
      drop(lease);
      operation.complete(settlement.clone());
      settlement
    }
    Ok(Some(_)) => {
      // Case (3): accepted unresolved record for THIS attempt -> fence & verify
      // worker closure (`H1`), then write NeedsRecovery once under lease (`C2`).
      if let Some(worker) = worker {
        if !close_worker_for_recovery(gate, worker, &mut lease).await {
          return RestoreSettlement::NeedsRecovery {
            detail: "the database worker did not confirm closure during restore reconciliation"
              .to_string(),
          };
        }
      }
      let decided = RestoreSettlement::NeedsRecovery {
        detail: "the restore task ended before recording a settlement; needs_recovery was recorded"
          .to_string(),
      };
      let effective =
        finish_restore_operation_with_lease(gate, operation, decided, &mut lease).await;
      if lease.is_none() {
        // Terminal-write blocking task panicked and dropped the backup lease:
        // keep `settlement_owned = true` so reconciliation retries under a
        // reacquired lease rather than releasing ownership without one.
        return effective;
      }
      gate.release_to_idle(Some(effective.clone()), Some(operation));
      drop(lease);
      operation.complete(effective.clone());
      effective
    }
    Ok(None) => {
      // Case (1): missing `accepted` record -> no terminal write, preserve
      // prior `last` on the gate atomically, complete waiters locally as cancelled.
      let cancelled =
        RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed));
      gate.release_to_idle(None, Some(operation));
      drop(lease);
      operation.complete(cancelled.clone());
      cancelled
    }
  }
}

/// Immediately fences database admissions (`begin_shutdown`) and performs a
/// verified bounded close through `DbWorker::close_holding` (`H1`, `M1`, `C2`),
/// returning `true` only when `CloseResult.closed` is confirmed.
async fn close_worker_for_recovery(
  gate: &RestoreGate,
  worker: &Arc<DbWorker>,
  lease: &mut Option<BackupGuard>,
) -> bool {
  if lease.is_none() {
    return false;
  }
  worker.begin_shutdown();
  let blocking = gate.begin_blocking();
  let held = lease.take();
  let (close, returned) = worker
    .close_holding(RESTORE_FENCED_CLOSE_DEADLINE, (blocking, held))
    .await;
  if let Some((_blocking, held)) = returned {
    *lease = held;
  }
  close.closed && lease.is_some()
}

/// Records a completed snapshot in the bounded history cache.
pub(crate) fn record_completed_status(status: RestoreOperationStatus) {
  lock_registry().push_completed(status);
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
        snapshot
          .newest_unresolved()
          .cloned()
          .or_else(|| snapshot.operations.first().cloned())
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

fn restore_status_from_record(record: RestoreOperationRecord) -> RestoreOperationStatus {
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
    settlement: None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir = std::env::temp_dir().join(format!("rtwiki-op-{label}-{}", uuid::Uuid::new_v4()));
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

  #[test]
  fn stages_classify() {
    assert!(RestoreStage::NeedsRecovery.is_terminal());
    assert!(!RestoreStage::RollingBack.is_terminal());
    assert!(RestoreStage::PreservingLiveDatabase.may_have_changed_files());
    assert!(!RestoreStage::ClosingDatabase.may_have_changed_files());
  }

  #[tokio::test]
  async fn an_operation_settles_once() {
    let dir = TempDir::new("settle");
    let operation = RestoreOperation::with_id(dir.path().to_path_buf(), "op-1".to_string());
    let waiter = {
      let operation = std::sync::Arc::clone(&operation);
      tokio::spawn(async move { operation.wait().await })
    };
    operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("x"),
      checkpoint_warning: None,
    }));
    operation.settle(RestoreSettlement::NeedsRecovery {
      detail: "late".to_string(),
    });
    assert_eq!(operation.stage(), RestoreStage::Succeeded);
    let settlement = waiter.await.expect("waiter");
    assert!(settlement.is_ok());
  }
}
