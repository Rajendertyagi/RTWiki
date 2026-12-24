//! The observable restore operation: stage machine, in-memory supervisor
//! handle, and the durable control-ledger record (ADR-061).
//!
//! The control ledger (`data/restore-control.sqlite`) is the single durable
//! operation record for both the legacy swap path and the native restore path.
//! The JSON journal/operations files are not used. A restore that has not been
//! activated in the route still records through this same ledger so there is no
//! second record system.

use super::candidate::resolve_backup_candidate;
use super::gate::{restore_gate, RestoreAdmission};
use super::generation::read_generation_file;
use super::ledger::{
  inspect_control_ledger, ControlLedger, ControlLedgerRead, LedgerStage, RestoreOperationRecord,
};
use super::types::RestoreOutcome;
use crate::core::config::DATABASE_FILENAME;
use crate::features::settings::repo::{new_generation, GENERATION_BASELINE};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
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
        let restored = new_generation();
        let record = RestoreOperationRecord::accepted(id, original, restored, None, &now_string());
        let _ = ledger.record_accepted(&record);
      }
    }
    op
  }

  pub fn with_id(data_dir: PathBuf, id: String) -> std::sync::Arc<Self> {
    std::sync::Arc::new(Self {
      id,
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
  /// Supervisors call this before persisting durable history and cancelling
  /// the shutdown signal, then wake waiters in [`complete`](Self::complete).
  pub fn settle_silent(&self, settlement: RestoreSettlement) {
    let mut state = self.lock();
    if state.settlement.is_some() {
      return;
    }
    state.stage = settlement.stage();
    state.settlement = Some(settlement);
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
    let ledger = ControlLedger::open_existing(&self.data_dir)
      .map_err(|err| format!("the restore control ledger could not be opened: {err}"))?;
    let now = now_string();
    let ledger_stage = stage.ledger_stage();
    // Acceptance is recorded by begin_restore_operation/new; later stages
    // update it. A missing record means the durable acceptance was not written.
    if ledger_stage == LedgerStage::Accepted {
      return Ok(());
    }
    if ledger_stage.is_settled() || ledger_stage == LedgerStage::NeedsRecovery {
      ledger
        .record_terminal(&self.id, ledger_stage, detail, &now)
        .map(|_| ())
        .map_err(|err| format!("the restore outcome could not be recorded: {}", err.0))
    } else {
      let changed = ledger
        .update_stage(&self.id, ledger_stage, detail, &now)
        .map_err(|err| format!("the restore control stage could not be recorded: {}", err.0))?;
      if !changed {
        return Err(
          "the restore control record is missing; refusing to continue without a durable record"
            .to_string(),
        );
      }
      Ok(())
    }
  }

  /// Wakes [`wait`](Self::wait) after durable history and any shutdown signal
  /// have been applied. The settlement must already be recorded: waiters read
  /// it through [`settlement`](Self::settlement), never through this call.
  pub fn complete(&self) {
    debug_assert!(
      self.lock().settlement.is_some(),
      "complete() must not run before the settlement is recorded"
    );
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
}

const RETAINED_OPERATIONS: usize = 64;

#[derive(Default)]
struct Registry {
  active: Option<std::sync::Arc<RestoreOperation>>,
  completed: VecDeque<RestoreOperationStatus>,
  /// Latches a ledger write failure per data directory in this process,
  /// matching `ledger::WRITE_FAILURES` so one corrupt/blocked ledger refuses
  /// further restores on that directory without poisoning unrelated ones.
  history_unavailable: Option<HashMap<PathBuf, String>>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
  active: None,
  completed: VecDeque::new(),
  history_unavailable: None,
});

impl Registry {
  fn begin(
    &mut self,
    data_dir: PathBuf,
    requested_id: Option<String>,
  ) -> Result<(std::sync::Arc<RestoreOperation>, String), BeginRestoreError> {
    if restore_gate().admission() != RestoreAdmission::Running {
      return Err(BeginRestoreError::AdmissionClosed);
    }
    if let Some(detail) = self
      .history_unavailable
      .as_ref()
      .and_then(|map| map.get(&data_dir))
    {
      return Err(BeginRestoreError::HistoryUnavailable {
        detail: detail.clone(),
      });
    }
    if let Some(active) = &self.active {
      return Err(BeginRestoreError::Overlapping {
        operation_id: active.id().to_string(),
      });
    }
    let operation_id = requested_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let operation = RestoreOperation::with_id(data_dir, operation_id.clone());
    self.active = Some(std::sync::Arc::clone(&operation));
    Ok((operation, operation_id))
  }

  fn prepare_finish(&self, operation: &std::sync::Arc<RestoreOperation>) -> Option<PathBuf> {
    let is_active = self
      .active
      .as_ref()
      .is_some_and(|active| std::sync::Arc::ptr_eq(active, operation));
    if !is_active || operation.settlement().is_none() {
      return None;
    }
    Some(operation.data_dir.clone())
  }

  fn release_finished(&mut self, operation: &std::sync::Arc<RestoreOperation>) {
    let is_active = self
      .active
      .as_ref()
      .is_some_and(|active| std::sync::Arc::ptr_eq(active, operation));
    if !is_active {
      return;
    }
    self.active = None;
    self.completed.push_back(operation.snapshot());
    while self.completed.len() > RETAINED_OPERATIONS {
      self.completed.pop_front();
    }
  }

  fn rollback_active(&mut self, operation: &std::sync::Arc<RestoreOperation>) {
    let is_active = self
      .active
      .as_ref()
      .is_some_and(|active| std::sync::Arc::ptr_eq(active, operation));
    if is_active {
      self.active = None;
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

/// Claims the one restore slot and records acceptance in the control ledger
/// before returning, so the 202 response never precedes the durable record.
/// The ledger is the single durable record (no JSON journal/history files).
pub async fn begin_restore_operation(
  data_dir: PathBuf,
  requested_id: Option<String>,
) -> Result<std::sync::Arc<RestoreOperation>, BeginRestoreError> {
  begin_restore_operation_with_candidate(data_dir, requested_id, None).await
}

/// [`begin_restore_operation`] that also records the candidate filename in the
/// durable acceptance record.
pub async fn begin_restore_operation_with_candidate(
  data_dir: PathBuf,
  requested_id: Option<String>,
  candidate_filename: Option<String>,
) -> Result<std::sync::Arc<RestoreOperation>, BeginRestoreError> {
  let read_dir = data_dir.clone();
  let requested = requested_id.clone();
  let candidate = candidate_filename.clone();
  let result = tokio::task::spawn_blocking(move || {
    begin_restore_operation_blocking(&read_dir, requested.as_deref(), candidate)
  })
  .await
  .map_err(|err| BeginRestoreError::HistoryUnavailable {
    detail: format!("the restore admission task failed: {err}"),
  })?;
  result
}

fn begin_restore_operation_blocking(
  data_dir: &Path,
  requested_id: Option<&str>,
  candidate_filename: Option<String>,
) -> Result<std::sync::Arc<RestoreOperation>, BeginRestoreError> {
  // The candidate is recorded in the durable acceptance row, and the ledger's
  // read contract refuses a row whose candidate is not a bare file name. A
  // name that would fail later must be refused now: once persisted, such a
  // row can never be settled and would disable restores after a restart.
  if let Some(name) = &candidate_filename {
    if resolve_backup_candidate(data_dir, name).is_err() {
      return Err(BeginRestoreError::InvalidCandidate {
        filename: name.clone(),
      });
    }
  }
  let (operation, operation_id) =
    lock_registry().begin(data_dir.to_path_buf(), requested_id.map(str::to_string))?;

  let ledger = match ControlLedger::open_existing(data_dir) {
    Ok(ledger) => ledger,
    Err(detail) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::HistoryUnavailable { detail });
    }
  };

  match ledger.find(&operation_id) {
    Ok(Some(_)) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::Duplicate { operation_id });
    }
    Ok(None) => {}
    Err(detail) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::HistoryUnavailable { detail });
    }
  }

  match ledger.newest_unresolved() {
    Ok(Some(active)) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::Overlapping {
        operation_id: active.operation_id,
      });
    }
    Ok(None) => {}
    Err(detail) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::HistoryUnavailable { detail });
    }
  }

  if let Some(name) = &candidate_filename {
    operation.candidate(name);
  }
  let original = match read_original_generation(data_dir) {
    Ok(original) => original,
    Err(detail) => {
      lock_registry().rollback_active(&operation);
      return Err(BeginRestoreError::HistoryUnavailable { detail });
    }
  };
  let restored = new_generation();
  let record = RestoreOperationRecord::accepted(
    operation_id,
    original,
    restored,
    candidate_filename,
    &now_string(),
  );
  if let Err(err) = ledger.record_accepted(&record) {
    lock_registry().rollback_active(&operation);
    return Err(BeginRestoreError::HistoryUnavailable { detail: err.0 });
  }

  Ok(operation)
}

/// The single terminal writer: persists the decided settlement into the control
/// ledger (the slot is released either way) and returns the **effective**
/// settlement that must be published as [`GatePhase::Settled`](super::gate::GatePhase).
///
/// A write failure never rewrites the decided outcome: it is applied in memory
/// as [`RestoreSettlement::NeedsRecovery`] and the per-data-directory
/// `history_unavailable` latch is set, so the next admission refuses instead of
/// silently losing the duplicate guarantee.
pub async fn finish_restore_operation(
  operation: &std::sync::Arc<RestoreOperation>,
  decided: RestoreSettlement,
) -> RestoreSettlement {
  let active_dir = lock_registry().prepare_finish(operation);
  let data_dir = match active_dir {
    Some(dir) => dir,
    None if !operation.data_dir.as_os_str().is_empty() && operation.settlement().is_some() => {
      operation.data_dir.clone()
    }
    // Nothing to finish (no slot and no settlement): the decision stands and
    // there is no history to persist. The decided settlement is still stored
    // (first settlement wins) and waiters are woken, so `wait()` can observe
    // it.
    None => {
      operation.settle_silent(decided.clone());
      operation.complete();
      return decided;
    }
  };
  let operation_id = operation.id().to_string();
  let stage = operation.stage();
  let detail = match operation.settlement() {
    Some(RestoreSettlement::NeedsRecovery { detail }) => Some(detail),
    Some(RestoreSettlement::Finished(RestoreOutcome::Err(failure))) => Some(format!("{failure:?}")),
    _ => None,
  };
  let result = tokio::task::spawn_blocking(move || {
    let ledger = ControlLedger::open_existing(&data_dir).map_err(|err| err.to_string())?;
    let terminal = match stage {
      RestoreStage::Succeeded => LedgerStage::Succeeded,
      RestoreStage::NeedsRecovery => LedgerStage::NeedsRecovery,
      _ => LedgerStage::Failed,
    };
    ledger
      .record_terminal(&operation_id, terminal, detail.as_deref(), &now_string())
      .map(|_| ())
      .map_err(|err| err.0)
  })
  .await;

  let failure = match result {
    Ok(Ok(())) => None,
    Ok(Err(detail)) => Some(detail),
    Err(err) => Some(format!("the restore history write task failed: {err}")),
  };
  let latch_dir = operation.data_dir.clone();
  let effective = match failure {
    Some(detail) => {
      // The decision is not rewritten: the effective settlement is needs
      // recovery, and history for this data directory is latched off until the
      // next restart (NF-1/NF-2).
      let effective = RestoreSettlement::NeedsRecovery {
        detail: detail.clone(),
      };
      let mut registry = lock_registry();
      registry.record_history_failure(latch_dir, detail);
      // Keep the in-memory settlement in step with what was published.
      operation.settle_silent(effective.clone());
      registry.release_finished(operation);
      effective
    }
    None => {
      lock_registry().release_finished(operation);
      decided
    }
  };
  operation.complete();
  effective
}

pub fn live_restore_status(requested_id: Option<&str>) -> Option<RestoreOperationStatus> {
  let registry = lock_registry();
  if let Some(active) = &registry.active {
    if requested_id.is_none_or(|id| id == active.id()) {
      return Some(active.snapshot());
    }
  }
  let requested_id = requested_id?;
  registry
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
    }));
    operation.settle(RestoreSettlement::NeedsRecovery {
      detail: "late".to_string(),
    });
    assert_eq!(operation.stage(), RestoreStage::Succeeded);
    let settlement = waiter.await.expect("waiter");
    assert!(settlement.is_ok());
  }
}
