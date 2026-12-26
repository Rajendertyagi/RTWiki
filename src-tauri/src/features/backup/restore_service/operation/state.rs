use super::super::ledger::{ControlLedger, LedgerStage};
use super::super::types::{RestoreFailure, RestoreOutcome};
use crate::features::settings::repo::new_generation;
use serde::Serialize;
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

  pub(super) fn ledger_stage(self) -> LedgerStage {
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

  pub fn detail(&self) -> Option<String> {
    match self {
      Self::NeedsRecovery { detail } => Some(detail.clone()),
      Self::Finished(RestoreOutcome::Err(RestoreFailure::SwapFailed { detail, .. })) => {
        Some(detail.clone())
      }
      Self::Finished(RestoreOutcome::Err(other)) => Some(other.kind().to_string()),
      Self::Finished(RestoreOutcome::Ok { .. }) => None,
    }
  }
}

pub(super) struct OperationState {
  pub(super) stage: RestoreStage,
  candidate_filename: Option<String>,
  pub(super) pre_restore_filename: Option<String>,
  pub(super) worker_state: JournalWorkerState,
  pub(super) settlement: Option<RestoreSettlement>,
}

/// One observable restore operation. The supervisor owns it, the restore task
/// reports stages into it, and the route waits on [`wait`](Self::wait) for the
/// terminal settlement.
///
/// Durable state is the control ledger. The in-memory state exists so the live
/// process can answer status and join the supervisor.
pub struct RestoreOperation {
  pub(super) id: String,
  /// Unique per-attempt restore generation identity (`H2`). Persisted as
  /// `restored_generation` at durable acceptance so reconciliation can prove
  /// whether a ledger row with the same `operation_id` belongs to THIS attempt
  /// or an earlier one.
  pub(super) target_generation: String,
  pub(super) data_dir: PathBuf,
  pub(super) state: Mutex<OperationState>,
  pub(super) settled: Notify,
}

impl RestoreOperation {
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

  pub(super) fn lock(&self) -> MutexGuard<'_, OperationState> {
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

  pub fn worker_state(&self, worker_state: JournalWorkerState) {
    self.lock().worker_state = worker_state;
  }

  /// Stores the **effective** settlement in memory without notifying,
  /// overwriting any earlier value so a failed terminal write can never leave
  /// an optimistic outcome visible.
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
    snapshot.detail = settlement.detail();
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

  pub(super) fn persist(&self, stage: RestoreStage, detail: Option<&str>) -> Result<(), String> {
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

pub(super) fn now_string() -> String {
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
  pub detail: Option<String>,
  pub settlement: Option<RestoreSettlement>,
}

impl RestoreOperationStatus {
  pub fn state(&self) -> &'static str {
    match self.stage {
      RestoreStage::Accepted => "starting",
      RestoreStage::Succeeded => "succeeded",
      RestoreStage::Failed => "failed",
      RestoreStage::NeedsRecovery => "needs_recovery",
      _ => "running",
    }
  }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOperationWireStatus {
  pub operation_id: String,
  pub stage: RestoreStage,
  pub state: &'static str,
  pub candidate_filename: Option<String>,
  pub pre_restore_filename: Option<String>,
  pub worker_state: JournalWorkerState,
  pub updated_at: Option<String>,
  pub detail: Option<String>,
}

impl From<&RestoreOperationStatus> for RestoreOperationWireStatus {
  fn from(status: &RestoreOperationStatus) -> Self {
    Self {
      operation_id: status.operation_id.clone(),
      stage: status.stage,
      state: status.state(),
      candidate_filename: status.candidate_filename.clone(),
      pre_restore_filename: status.pre_restore_filename.clone(),
      worker_state: status.worker_state,
      updated_at: status.updated_at.clone(),
      detail: status.detail.clone(),
    }
  }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RestoreStatusRead {
  Found {
    operation: RestoreOperationWireStatus,
    #[serde(rename = "restoreReady")]
    restore_ready: bool,
  },
  NotFound {
    #[serde(rename = "restoreReady")]
    restore_ready: bool,
  },
  Unavailable {
    detail: String,
  },
}

impl RestoreOperation {
  pub fn snapshot(&self) -> RestoreOperationStatus {
    let state = self.lock();
    let detail = state
      .settlement
      .as_ref()
      .and_then(|settlement| settlement.detail());
    RestoreOperationStatus {
      operation_id: self.id.clone(),
      stage: state.stage,
      candidate_filename: state.candidate_filename.clone(),
      pre_restore_filename: state.pre_restore_filename.clone(),
      worker_state: state.worker_state,
      updated_at: None,
      detail,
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
