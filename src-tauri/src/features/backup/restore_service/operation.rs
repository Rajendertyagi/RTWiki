//! The observable restore operation: its stage machine, the durable journal
//! and the supervisor's settlement record (P1.4).
//!
//! A restore replaces the database file, so a crash or a panic can leave the
//! live path missing while the previous wiki sits under a preserved name. The
//! journal is a tiny versioned record in `data/` - outside the SQLite file, so
//! it survives the replacement - saying what was attempted. It stores only an
//! operation id, a stage, the candidate and pre-restore **filenames**, the
//! worker state and a timestamp: never an absolute path or user content.
//!
//! Every update is written through a temp file that is flushed and renamed
//! over the journal, so a crash leaves either the previous complete record or
//! the new one, never a torn file. Startup combines the journal with the files
//! it finds ([`super::leftovers::assess_restore_leftovers`]) and acts only when
//! both agree.

use super::gate::{restore_gate, RestoreAdmission};
use super::types::RestoreOutcome;
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

/// The journal's filename inside `data/` (`restore-journal.json`).
pub const RESTORE_JOURNAL_FILENAME: &str = "restore-journal.json";
/// The temp file an atomic journal update writes before replacing it.
const RESTORE_JOURNAL_TEMP_FILENAME: &str = "restore-journal.json.tmp";
/// Journal schema version. An unknown version is refused, never guessed at.
pub const RESTORE_JOURNAL_SCHEMA_VERSION: u32 = 1;

/// The observable stage of one restore operation. Its serde name (snake_case)
/// is the one representation, shared by the journal record and the status API.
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
}

/// The serde name, for human-readable messages. Delegates to the one
/// representation instead of keeping a second mapping table.
impl std::fmt::Display for RestoreStage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let value = serde_json::to_value(self).map_err(|_| std::fmt::Error)?;
    f.write_str(value.as_str().unwrap_or("unknown"))
  }
}

/// The SQLite worker's state as recorded in the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JournalWorkerState {
  Open,
  Closed,
  Reopened,
  Unknown,
}

/// One durable journal record. Filenames only - see the module docs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreJournal {
  pub schema_version: u32,
  pub operation_id: String,
  /// Typed, so an unknown stage is a refusal to read rather than a silent
  /// downgrade of the record's meaning.
  pub stage: RestoreStage,
  pub candidate_filename: Option<String>,
  pub pre_restore_filename: Option<String>,
  pub worker_state: JournalWorkerState,
  pub updated_at: String,
}

/// What reading the journal found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreJournalRead {
  /// No journal on disk (the normal case).
  Absent,
  /// A valid journal of the supported schema version.
  Valid(RestoreJournal),
  /// A journal exists but cannot be trusted (unreadable, malformed, an
  /// unknown schema version, or a stage this version does not know). Startup
  /// must refuse while restore files exist.
  Unreadable(String),
}

/// `data/restore-journal.json`.
pub fn restore_journal_path(data_dir: &Path) -> PathBuf {
  data_dir.join(RESTORE_JOURNAL_FILENAME)
}

/// Reads and validates the journal. An empty data directory (the default test
/// instance) never has one.
pub fn read_restore_journal(data_dir: &Path) -> RestoreJournalRead {
  if data_dir.as_os_str().is_empty() {
    return RestoreJournalRead::Absent;
  }
  let raw = match std::fs::read(restore_journal_path(data_dir)) {
    Ok(raw) => raw,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return RestoreJournalRead::Absent,
    Err(err) => {
      return RestoreJournalRead::Unreadable(format!("the restore journal cannot be read: {err}"))
    }
  };
  let journal: RestoreJournal = match serde_json::from_slice(&raw) {
    Ok(journal) => journal,
    Err(err) => {
      return RestoreJournalRead::Unreadable(format!("the restore journal is malformed: {err}"))
    }
  };
  if journal.schema_version != RESTORE_JOURNAL_SCHEMA_VERSION {
    return RestoreJournalRead::Unreadable(format!(
      "the restore journal uses unsupported schema version {}",
      journal.schema_version
    ));
  }
  RestoreJournalRead::Valid(journal)
}

/// Atomically replaces `path` with `bytes`: write the temp file, flush it to
/// disk, then rename over the destination. A crash leaves either the previous
/// complete file or the new one, never a torn record.
///
/// One helper for both durable records here: the restore journal (replaced on
/// every stage) and the completed-operation history (a bounded list). Their
/// semantics stay in their own readers/writers.
fn replace_file_atomically(path: &Path, temp: &Path, bytes: &[u8]) -> std::io::Result<()> {
  let mut file = std::fs::File::create(temp)?;
  file.write_all(bytes)?;
  file.sync_all()?;
  drop(file);
  std::fs::rename(temp, path)
}

/// Writes the journal atomically: temp file, flush, then replace. A crash
/// leaves either the previous complete record or the new one.
pub fn write_restore_journal(data_dir: &Path, journal: &RestoreJournal) -> std::io::Result<()> {
  let path = restore_journal_path(data_dir);
  let temp = data_dir.join(RESTORE_JOURNAL_TEMP_FILENAME);
  let bytes = serde_json::to_vec_pretty(journal).map_err(std::io::Error::other)?;
  replace_file_atomically(&path, &temp, &bytes)
}

/// Removes the journal (and a stale temp file). Best effort: a missing journal
/// is not an error.
pub fn remove_restore_journal(data_dir: &Path) {
  if data_dir.as_os_str().is_empty() {
    return;
  }
  let _ = std::fs::remove_file(restore_journal_path(data_dir));
  let _ = std::fs::remove_file(data_dir.join(RESTORE_JOURNAL_TEMP_FILENAME));
}

/// Adjacent durable record of completed operation ids. The journal holds only
/// the latest operation and is removed once settled, so this bounded list is
/// what refuses a delayed duplicate after a restart.
const RESTORE_OPERATIONS_FILENAME: &str = "restore-operations.json";
const RESTORE_OPERATIONS_TEMP_FILENAME: &str = "restore-operations.json.tmp";
const RESTORE_OPERATIONS_SCHEMA_VERSION: u32 = 1;

/// The on-disk shape of the completed-id record.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompletedOperations {
  #[serde(default)]
  schema_version: u32,
  #[serde(default)]
  completed_operation_ids: Vec<String>,
}

/// `data/restore-operations.json`.
pub fn restore_operations_path(data_dir: &Path) -> PathBuf {
  data_dir.join(RESTORE_OPERATIONS_FILENAME)
}

/// What reading the completed-operation record found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CompletedOperationsRead {
  /// No record: no operation was completed under this data directory.
  Absent,
  /// The recorded operation ids.
  Valid(Vec<String>),
  /// A record exists but cannot be trusted. Refusing is safer than forgetting:
  /// it might name the very id a delayed duplicate is asking for.
  Unusable(String),
}

/// Reads the completed operation ids. A missing file is an empty history; a
/// corrupt or unknown-version one is reported as unusable (never silently
/// treated as empty).
fn read_completed_operations(data_dir: &Path) -> CompletedOperationsRead {
  if data_dir.as_os_str().is_empty() {
    return CompletedOperationsRead::Absent;
  }
  let raw = match std::fs::read(restore_operations_path(data_dir)) {
    Ok(raw) => raw,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
      return CompletedOperationsRead::Absent
    }
    Err(err) => {
      return CompletedOperationsRead::Unusable(format!(
        "the restore history record cannot be read: {err}"
      ))
    }
  };
  match serde_json::from_slice::<CompletedOperations>(&raw) {
    Ok(record) if record.schema_version == RESTORE_OPERATIONS_SCHEMA_VERSION => {
      CompletedOperationsRead::Valid(record.completed_operation_ids)
    }
    Ok(record) => CompletedOperationsRead::Unusable(format!(
      "the restore history record uses unsupported schema version {}",
      record.schema_version
    )),
    Err(err) => {
      CompletedOperationsRead::Unusable(format!("the restore history record is malformed: {err}"))
    }
  }
}

/// Writes the completed ids atomically (temp file, flush, replace).
fn write_completed_operations(data_dir: &Path, ids: &[String]) -> std::io::Result<()> {
  let path = restore_operations_path(data_dir);
  let temp = data_dir.join(RESTORE_OPERATIONS_TEMP_FILENAME);
  let record = CompletedOperations {
    schema_version: RESTORE_OPERATIONS_SCHEMA_VERSION,
    completed_operation_ids: ids.to_vec(),
  };
  let bytes = serde_json::to_vec_pretty(&record).map_err(std::io::Error::other)?;
  replace_file_atomically(&path, &temp, &bytes)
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

  /// The stage this settlement records.
  pub fn stage(&self) -> RestoreStage {
    match self {
      Self::Finished(RestoreOutcome::Ok { .. }) => RestoreStage::Succeeded,
      Self::Finished(RestoreOutcome::Err(_)) => RestoreStage::Failed,
      Self::NeedsRecovery { .. } => RestoreStage::NeedsRecovery,
    }
  }
}

/// Mutable part of one operation, guarded by a single std mutex that is never
/// held across an `.await`.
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
/// The supervisor task's [`JoinHandle`] is retained here too: a shutdown path
/// must be able to bounded-join it after the admission barrier passed, so the
/// settlement and recovery tail can never be dropped with the runtime.
pub struct RestoreOperation {
  id: String,
  data_dir: PathBuf,
  state: Mutex<OperationState>,
  settled: Notify,
  supervisor: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RestoreOperation {
  /// Creates the operation (stage `accepted`) and records it in the journal.
  pub fn new(data_dir: PathBuf) -> std::sync::Arc<Self> {
    Self::with_id(data_dir, uuid::Uuid::new_v4().to_string())
  }

  /// [`new`](Self::new) with an explicit operation id (the route passes the
  /// client's id, or the server-generated fallback).
  pub fn with_id(data_dir: PathBuf, id: String) -> std::sync::Arc<Self> {
    let operation = std::sync::Arc::new(Self {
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
      supervisor: tokio::sync::Mutex::new(None),
    });
    if let Err(err) = operation.persist() {
      log::warn!("{err} (operation {})", operation.id);
    }
    operation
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

  /// Moves to `stage` and rewrites the journal. A persistence failure is
  /// returned: for a stage that precedes a destructive step the caller must
  /// stop instead of moving files it could not record.
  pub fn enter(&self, stage: RestoreStage) -> Result<(), String> {
    self.lock().stage = stage;
    self.persist()
  }

  /// [`enter`](Self::enter) for a stage whose loss only costs detail: the
  /// failure is logged, never fatal.
  pub fn note(&self, stage: RestoreStage) {
    if let Err(err) = self.enter(stage) {
      log::warn!("{err} (operation {}, stage {stage})", self.id);
    }
  }

  /// Records the resolved candidate's filename (never a path).
  pub fn candidate(&self, filename: &str) {
    self.lock().candidate_filename = Some(filename.to_string());
    if let Err(err) = self.persist() {
      log::warn!("{err} (operation {})", self.id);
    }
  }

  /// Records the preserved database's filename (never a path). Returns an
  /// error when the recovery record could not be made durable: the caller
  /// must not move the database then.
  pub fn pre_restore(&self, path: &Path) -> Result<(), String> {
    self.lock().pre_restore_filename = path
      .file_name()
      .map(|name| name.to_string_lossy().into_owned());
    self.persist()
  }

  /// Records the SQLite worker's state at this stage.
  pub fn worker_state(&self, worker_state: JournalWorkerState) {
    self.lock().worker_state = worker_state;
    if let Err(err) = self.persist() {
      log::warn!("{err} (operation {})", self.id);
    }
  }

  /// Records the terminal settlement (stage `succeeded`, `failed` or
  /// `needs_recovery`) and wakes every waiter. Only the first settlement wins.
  pub fn settle(&self, settlement: RestoreSettlement) {
    {
      let mut state = self.lock();
      if state.settlement.is_some() {
        return;
      }
      state.stage = settlement.stage();
      state.settlement = Some(settlement);
    }
    if let Err(err) = self.persist() {
      // Nothing more can be done here: the settlement is in memory and the
      // files on disk are still the authority for startup.
      log::error!("{err} (operation {}, settlement)", self.id);
    }
    self.settled.notify_waiters();
  }

  /// Waits for the terminal settlement. Never blocks a thread: a lost wake is
  /// impossible because the waiter registers before re-checking the state.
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

  /// Keeps the supervisor task's handle so a shutdown path can join it.
  ///
  /// Called once on a freshly created operation, before it is registered
  /// anywhere, so the lock is provably uncontended.
  pub fn adopt_supervisor(&self, handle: tokio::task::JoinHandle<()>) {
    match self.supervisor.try_lock() {
      Ok(mut slot) => *slot = Some(handle),
      Err(err) => log::error!("The restore supervisor handle could not be retained: {err:?}"),
    }
  }

  /// Bounded join of the supervisor task: `true` when it finished (or was
  /// already joined), `false` when the budget ran out first.
  ///
  /// The handle is awaited through the guard (`&mut *handle`), so a timeout or
  /// a cancelled join only drops the *wait*, never the handle: a later join
  /// finds the same supervisor and its real outcome instead of an empty slot
  /// that looks joined.
  pub async fn join_supervisor(&self, budget: Duration) -> bool {
    let mut slot = self.supervisor.lock().await;
    let Some(handle) = slot.as_mut() else {
      return true;
    };
    if tokio::time::timeout(budget, &mut *handle).await.is_ok() {
      *slot = None;
      true
    } else {
      false
    }
  }

  /// Writes the current state to the journal. The record is kept at every stage,
  /// including a terminal one: [`complete`](Self::complete) discards it only
  /// once the completed id is durable. The caller decides what a write failure
  /// means (critical stages stop, informational ones only log).
  fn persist(&self) -> Result<(), String> {
    if self.data_dir.as_os_str().is_empty() {
      return Ok(());
    }
    let journal = {
      let state = self.lock();
      RestoreJournal {
        schema_version: RESTORE_JOURNAL_SCHEMA_VERSION,
        operation_id: self.id.clone(),
        stage: state.stage,
        candidate_filename: state.candidate_filename.clone(),
        pre_restore_filename: state.pre_restore_filename.clone(),
        worker_state: state.worker_state,
        updated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
      }
    };
    write_restore_journal(&self.data_dir, &journal)
      .map_err(|err| format!("the restore journal could not be written: {err}"))
  }

  /// Discards the journal once the operation's history is durable. A recovery
  /// state keeps it (startup needs it), and so does a failed history write:
  /// the record naming the operation is the last authoritative trace.
  pub fn complete(&self, history_settled: bool) {
    let stage = self.stage();
    if !history_settled || !matches!(stage, RestoreStage::Succeeded | RestoreStage::Failed) {
      return;
    }
    remove_restore_journal(&self.data_dir);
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

/// The most recent restore supervisor. Kept process-wide (like the restore
/// gate) so every shutdown path can join it after its admission barrier
/// passed, without threading a handle through the lifecycle. Weak: a completed
/// operation is not kept alive by this slot.
static SUPERVISOR: Mutex<Option<std::sync::Weak<RestoreOperation>>> = Mutex::new(None);

/// Records the supervisor of the latest restore for shutdown-path joins.
pub fn register_restore_supervisor(operation: &std::sync::Arc<RestoreOperation>) {
  let weak = std::sync::Arc::downgrade(operation);
  match SUPERVISOR.lock() {
    Ok(mut slot) => *slot = Some(weak),
    Err(poisoned) => *poisoned.into_inner() = Some(weak),
  }
}

/// Bounded join of the most recent restore supervisor: `true` when it has
/// finished (or none exists), `false` when `budget` ran out. Called by the
/// backend's shutdown after `request_shutdown` succeeded -- the admission
/// barrier has then passed, so no restore holds its permit -- so the
/// settlement/recovery tail cannot be dropped with the runtime.
pub async fn join_restore_supervisor(budget: Duration) -> bool {
  let operation = SUPERVISOR.lock().map_or(None, |slot| {
    slot.as_ref().and_then(std::sync::Weak::upgrade)
  });
  match operation {
    Some(operation) => operation.join_supervisor(budget).await,
    None => true,
  }
}

// ---------------------------------------------------------------------------
// Operation status (P2.1)
// ---------------------------------------------------------------------------

/// A read-only view of one restore operation, from the live process or from
/// the journal on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOperationStatus {
  pub operation_id: String,
  pub stage: RestoreStage,
  pub candidate_filename: Option<String>,
  pub pre_restore_filename: Option<String>,
  pub worker_state: JournalWorkerState,
  pub updated_at: Option<String>,
  /// The terminal outcome when the operation has settled in this process.
  pub settlement: Option<RestoreSettlement>,
}

impl RestoreOperationStatus {
  /// The state the frontend shows: `starting`, `running`, `succeeded`,
  /// `failed` or `outcome-unknown`. A recovery state is never a failure: the
  /// outcome is unknown until the user acts.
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
  /// A snapshot of the operation's observable state.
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

/// Why a restore request was not accepted (P2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginRestoreError {
  /// Another restore is still unresolved; it is never queued behind it.
  Overlapping { operation_id: String },
  /// This operation id already ran (or is running): never execute it twice.
  Duplicate { operation_id: String },
  /// Shutdown has closed restore admission.
  AdmissionClosed,
  /// The completed-operation record cannot be read or written, so a delayed
  /// duplicate cannot be ruled out. No restore is admitted until RTWiki is
  /// restarted with a readable record.
  HistoryUnavailable { detail: String },
}

/// How many completed operation ids (with their settlement) are retained so a
/// delayed duplicate is rejected instead of running a second restore.
const RETAINED_OPERATIONS: usize = 64;

#[derive(Default)]
struct Registry {
  active: Option<std::sync::Arc<RestoreOperation>>,
  /// Full terminal status of settled operations: an explicit-id poll after
  /// completion still carries the candidate/pre-restore names and worker
  /// state instead of a bare id.
  completed: VecDeque<RestoreOperationStatus>,
  /// Why completed-id persistence is unavailable, if it failed. While set, no
  /// restore is admitted: after a restart the id could be forgotten and the
  /// same operation executed twice.
  history_unavailable: Option<String>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
  active: None,
  completed: VecDeque::new(),
  history_unavailable: None,
});

impl Registry {
  /// Claims the one restore slot. `history` is the durable completed-id record,
  /// read by the caller off this lock (and off the async workers).
  fn begin(
    &mut self,
    data_dir: PathBuf,
    requested_id: Option<String>,
    history: CompletedOperationsRead,
  ) -> Result<std::sync::Arc<RestoreOperation>, BeginRestoreError> {
    if restore_gate().admission() != RestoreAdmission::Running {
      return Err(BeginRestoreError::AdmissionClosed);
    }
    if let Some(detail) = &self.history_unavailable {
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
    // The in-memory record covers this process; the durable one covers every
    // earlier run, so a delayed duplicate never executes a second restore.
    let durably_completed = match history {
      CompletedOperationsRead::Absent => false,
      CompletedOperationsRead::Valid(ids) => ids.contains(&operation_id),
      // Fail closed: the record might name this id, and forgetting it would
      // let a delayed duplicate run a second restore.
      CompletedOperationsRead::Unusable(detail) => {
        return Err(BeginRestoreError::HistoryUnavailable { detail })
      }
    };
    if durably_completed
      || self
        .completed
        .iter()
        .any(|status| status.operation_id == operation_id)
    {
      return Err(BeginRestoreError::Duplicate { operation_id });
    }
    let operation = RestoreOperation::with_id(data_dir, operation_id);
    self.active = Some(std::sync::Arc::clone(&operation));
    Ok(operation)
  }

  /// Whether `operation` owns the slot, with the data directory whose durable
  /// record still has to be written. Does **not** release the slot: a second
  /// restore must not start before the completed id is durable.
  fn prepare_finish(&self, operation: &std::sync::Arc<RestoreOperation>) -> Option<PathBuf> {
    let is_active = self
      .active
      .as_ref()
      .is_some_and(|active| std::sync::Arc::ptr_eq(active, operation));
    // Only a settled operation is retained: an unsettled one keeps its slot.
    if !is_active || operation.settlement().is_none() {
      return None;
    }
    Some(operation.data_dir.clone())
  }

  /// Releases the slot after its durable record was written, retaining the
  /// full terminal status for an explicit-id poll.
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

  /// Records that the durable history cannot be trusted: no further restore is
  /// admitted rather than silently losing the duplicate guarantee.
  fn record_history_failure(&mut self, detail: String) {
    log::error!("{detail}; refusing further restores until RTWiki restarts");
    self.history_unavailable = Some(detail);
  }
}

fn lock_registry() -> MutexGuard<'static, Registry> {
  REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Appends one completed id to the durable record. `Err` is a reason for the
/// caller to refuse further restores.
fn persist_completed_id(data_dir: &Path, operation_id: &str) -> Result<(), String> {
  let mut ids = match read_completed_operations(data_dir) {
    CompletedOperationsRead::Absent => Vec::new(),
    CompletedOperationsRead::Valid(ids) => ids,
    // Never overwrite a record that could not be read: that would drop the
    // ids it holds.
    CompletedOperationsRead::Unusable(detail) => return Err(detail),
  };
  if !ids.iter().any(|id| id == operation_id) {
    ids.push(operation_id.to_string());
  }
  while ids.len() > RETAINED_OPERATIONS {
    ids.remove(0);
  }
  write_completed_operations(data_dir, &ids)
    .map_err(|err| format!("the restore history record could not be written: {err}"))
}

/// Claims the one restore slot for a new operation and journals its acceptance
/// before returning, so the 202 response never precedes the durable record.
/// `requested_id` is the client's operation id; absent means a server-generated
/// UUID. A completed id -- from this process or any earlier one -- is refused.
///
/// The durable record is read on the blocking pool, never under the registry
/// lock and never on an async worker.
pub async fn begin_restore_operation(
  data_dir: PathBuf,
  requested_id: Option<String>,
) -> Result<std::sync::Arc<RestoreOperation>, BeginRestoreError> {
  let read_dir = data_dir.clone();
  let history = tokio::task::spawn_blocking(move || read_completed_operations(&read_dir))
    .await
    .unwrap_or_else(|err| {
      CompletedOperationsRead::Unusable(format!("the restore history could not be read: {err}"))
    });
  lock_registry().begin(data_dir, requested_id, history)
}

/// Releases the restore slot once the supervisor settled, but only **after**
/// the completed id is durable: the slot stays taken (a second restore is
/// refused) while the record is written, and the write runs on the blocking
/// pool, never under the registry lock. A write failure keeps the slot
/// unreusable for restores (history unavailable) instead of only logging.
///
/// Returns whether the history is settled (`true` also when the operation was
/// not registered, e.g. an in-process test restore).
pub async fn finish_restore_operation(operation: &std::sync::Arc<RestoreOperation>) -> bool {
  let Some(data_dir) = lock_registry().prepare_finish(operation) else {
    return true;
  };
  let operation_id = operation.id().to_string();
  let result =
    tokio::task::spawn_blocking(move || persist_completed_id(&data_dir, &operation_id)).await;
  let failure = match result {
    Ok(Ok(())) => None,
    Ok(Err(detail)) => Some(detail),
    Err(err) => Some(format!("the restore history write task failed: {err}")),
  };
  let mut registry = lock_registry();
  let settled = failure.is_none();
  if let Some(detail) = failure {
    registry.record_history_failure(detail);
  }
  registry.release_finished(operation);
  settled
}

/// The live status of an operation in this process: the active operation, or a
/// retained completed one. Never touches the disk.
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

/// A status view built from the durable journal: it answers while SQLite is
/// closed for a swap or after a restart.
pub fn journal_restore_status(journal: &RestoreJournal) -> RestoreOperationStatus {
  RestoreOperationStatus {
    operation_id: journal.operation_id.clone(),
    // An unknown stage is treated as an unresolved outcome, never a success.
    stage: journal.stage,
    candidate_filename: journal.candidate_filename.clone(),
    pre_restore_filename: journal.pre_restore_filename.clone(),
    worker_state: journal.worker_state,
    updated_at: Some(journal.updated_at.clone()),
    settlement: None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-journal-{label}-{}", uuid::Uuid::new_v4()));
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

  fn journal(stage: RestoreStage) -> RestoreJournal {
    RestoreJournal {
      schema_version: RESTORE_JOURNAL_SCHEMA_VERSION,
      operation_id: "op-1".to_string(),
      stage,
      candidate_filename: Some("rtwiki-backup-daily".to_string()),
      pre_restore_filename: Some("rtwiki.pre-restore-x.sqlite".to_string()),
      worker_state: JournalWorkerState::Closed,
      updated_at: "2026-12-20T00:00:00.000Z".to_string(),
    }
  }

  #[test]
  fn stages_round_trip_and_classify() {
    for stage in [
      RestoreStage::Accepted,
      RestoreStage::Validating,
      RestoreStage::WaitingForBackup,
      RestoreStage::ClosingDatabase,
      RestoreStage::PreservingLiveDatabase,
      RestoreStage::CopyingCandidate,
      RestoreStage::Committing,
      RestoreStage::Succeeded,
      RestoreStage::RollingBack,
      RestoreStage::Failed,
      RestoreStage::NeedsRecovery,
    ] {
      // Serde is the one representation: it round-trips exactly.
      let encoded = serde_json::to_string(&stage).expect("serialize");
      let decoded: RestoreStage = serde_json::from_str(&encoded).expect("deserialize");
      assert_eq!(decoded, stage);
    }
    // The exact spellings the journal and the API have always used.
    assert_eq!(
      serde_json::to_string(&RestoreStage::NeedsRecovery).expect("serialize"),
      "\"needs_recovery\""
    );
    assert_eq!(
      serde_json::to_string(&RestoreStage::WaitingForBackup).expect("serialize"),
      "\"waiting_for_backup\""
    );
    assert_eq!(
      serde_json::to_string(&RestoreStage::PreservingLiveDatabase).expect("serialize"),
      "\"preserving_live_database\""
    );
    assert!(serde_json::from_str::<RestoreStage>("\"bogus\"").is_err());
    assert!(!RestoreStage::ClosingDatabase.may_have_changed_files());
    for stage in [
      RestoreStage::PreservingLiveDatabase,
      RestoreStage::CopyingCandidate,
      RestoreStage::Committing,
      RestoreStage::RollingBack,
      RestoreStage::NeedsRecovery,
    ] {
      assert!(stage.may_have_changed_files(), "{stage:?}");
    }
    assert!(RestoreStage::NeedsRecovery.is_terminal());
    assert!(!RestoreStage::RollingBack.is_terminal());
  }

  #[test]
  fn the_journal_round_trips_and_is_removed() {
    let dir = TempDir::new("roundtrip");
    assert_eq!(read_restore_journal(dir.path()), RestoreJournalRead::Absent);
    write_restore_journal(dir.path(), &journal(RestoreStage::CopyingCandidate)).expect("write");
    assert_eq!(
      read_restore_journal(dir.path()),
      RestoreJournalRead::Valid(journal(RestoreStage::CopyingCandidate))
    );
    // No absolute path or user content ever reaches the journal.
    let raw = std::fs::read_to_string(restore_journal_path(dir.path())).expect("raw");
    assert!(!raw.contains(&dir.path().to_string_lossy().to_string()));
    remove_restore_journal(dir.path());
    assert_eq!(read_restore_journal(dir.path()), RestoreJournalRead::Absent);
  }

  #[test]
  fn a_malformed_or_unknown_version_journal_is_unreadable() {
    let dir = TempDir::new("corrupt");
    std::fs::write(restore_journal_path(dir.path()), b"not json").expect("write");
    assert!(matches!(
      read_restore_journal(dir.path()),
      RestoreJournalRead::Unreadable(_)
    ));
    let mut future = journal(RestoreStage::Accepted);
    future.schema_version = RESTORE_JOURNAL_SCHEMA_VERSION + 1;
    write_restore_journal(dir.path(), &future).expect("write");
    assert!(matches!(
      read_restore_journal(dir.path()),
      RestoreJournalRead::Unreadable(_)
    ));
  }

  #[tokio::test]
  async fn an_operation_records_its_stages_and_settles_once() {
    let dir = TempDir::new("operation");
    let operation = RestoreOperation::new(dir.path().to_path_buf());
    assert_eq!(operation.stage(), RestoreStage::Accepted);
    operation
      .enter(RestoreStage::ClosingDatabase)
      .expect("enter");
    operation.candidate("rtwiki-backup-daily");
    operation
      .pre_restore(Path::new("rtwiki.pre-restore-x.sqlite"))
      .expect("pre-restore");
    operation.worker_state(JournalWorkerState::Closed);
    match read_restore_journal(dir.path()) {
      RestoreJournalRead::Valid(journal) => {
        assert_eq!(journal.stage, RestoreStage::ClosingDatabase);
        assert_eq!(
          journal.candidate_filename.as_deref(),
          Some("rtwiki-backup-daily")
        );
        assert_eq!(
          journal.pre_restore_filename.as_deref(),
          Some("rtwiki.pre-restore-x.sqlite")
        );
        assert_eq!(journal.worker_state, JournalWorkerState::Closed);
      }
      other => panic!("expected a valid journal: {other:?}"),
    }

    let waiter = {
      let operation = std::sync::Arc::clone(&operation);
      tokio::spawn(async move { operation.wait().await })
    };
    operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("x"),
    }));
    // A second settlement cannot overwrite the first.
    operation.settle(RestoreSettlement::NeedsRecovery {
      detail: "late".to_string(),
    });
    assert_eq!(operation.stage(), RestoreStage::Succeeded);
    let settlement = waiter.await.expect("waiter");
    assert!(settlement.is_ok(), "{settlement:?}");
    // The settled record stays until the completed id is durable...
    match read_restore_journal(dir.path()) {
      RestoreJournalRead::Valid(journal) => assert_eq!(journal.stage, RestoreStage::Succeeded),
      other => panic!("expected the settled journal: {other:?}"),
    }
    // ...and only then is it discarded.
    operation.complete(true);
    assert_eq!(read_restore_journal(dir.path()), RestoreJournalRead::Absent);
  }

  #[tokio::test]
  async fn a_needs_recovery_settlement_keeps_the_journal() {
    let dir = TempDir::new("needs-recovery");
    let operation = RestoreOperation::new(dir.path().to_path_buf());
    operation.settle(RestoreSettlement::NeedsRecovery {
      detail: "preserved".to_string(),
    });
    assert_eq!(operation.stage(), RestoreStage::NeedsRecovery);
    match read_restore_journal(dir.path()) {
      RestoreJournalRead::Valid(journal) => {
        assert_eq!(journal.stage, RestoreStage::NeedsRecovery);
        assert_eq!(journal.operation_id, operation.id());
      }
      other => panic!("expected the recovery journal to stay: {other:?}"),
    }
  }

  /// A completed operation id is retained durably: a fresh registry (the next
  /// process) still refuses it instead of running a second restore.
  #[tokio::test]
  async fn a_completed_operation_id_is_refused_after_a_restart() {
    let dir = TempDir::new("restart");
    let id = uuid::Uuid::new_v4().to_string();

    let mut first_run = Registry::default();
    let operation = first_run
      .begin(
        dir.path().to_path_buf(),
        Some(id.clone()),
        read_completed_operations(dir.path()),
      )
      .expect("the first restore is admitted");
    operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("rtwiki.pre-restore-x.sqlite"),
    }));
    let data_dir = first_run.prepare_finish(&operation).expect("prepared");
    persist_completed_id(&data_dir, operation.id()).expect("persist");
    first_run.release_finished(&operation);
    match read_completed_operations(dir.path()) {
      CompletedOperationsRead::Valid(ids) => assert!(
        ids.contains(&id),
        "the id is recorded durably, beside the journal"
      ),
      other => panic!("expected the durable record: {other:?}"),
    }

    // A restart: a brand-new in-memory registry over the same data directory.
    let mut restarted = Registry::default();
    match restarted.begin(
      dir.path().to_path_buf(),
      Some(id.clone()),
      read_completed_operations(dir.path()),
    ) {
      Err(BeginRestoreError::Duplicate { operation_id }) => assert_eq!(operation_id, id),
      other => panic!("a delayed duplicate must be refused: {other:?}"),
    }
    // A different id is still admitted.
    let next = restarted
      .begin(
        dir.path().to_path_buf(),
        None,
        read_completed_operations(dir.path()),
      )
      .expect("a new operation");
    let _ = restarted.prepare_finish(&next);
  }

  /// A history record that exists but cannot be trusted refuses admission:
  /// treating it as empty would let a delayed duplicate run a second restore.
  #[tokio::test]
  async fn an_unreadable_history_record_refuses_admission() {
    let dir = TempDir::new("history-corrupt");
    let record_path = restore_operations_path(dir.path());
    let mut registry = Registry::default();

    std::fs::write(&record_path, b"not json").expect("corrupt record");
    match registry.begin(
      dir.path().to_path_buf(),
      Some(uuid::Uuid::new_v4().to_string()),
      read_completed_operations(dir.path()),
    ) {
      Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
      other => panic!("a malformed history record must fail closed: {other:?}"),
    }

    let future = CompletedOperations {
      schema_version: RESTORE_OPERATIONS_SCHEMA_VERSION + 1,
      completed_operation_ids: Vec::new(),
    };
    std::fs::write(
      &record_path,
      serde_json::to_vec(&future).expect("serialize"),
    )
    .expect("write");
    match registry.begin(
      dir.path().to_path_buf(),
      None,
      read_completed_operations(dir.path()),
    ) {
      Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
      other => panic!("an unsupported history version must fail closed: {other:?}"),
    }

    // A missing record is an empty history: admission works again.
    std::fs::remove_file(&record_path).expect("remove");
    let operation = registry
      .begin(
        dir.path().to_path_buf(),
        None,
        read_completed_operations(dir.path()),
      )
      .expect("admitted");
    let _ = registry.prepare_finish(&operation);
  }

  /// A history write that fails is surfaced by refusing further restores:
  /// otherwise the duplicate guarantee would silently be lost at restart.
  #[tokio::test]
  async fn a_failed_history_write_refuses_the_next_restore() {
    let dir = TempDir::new("history-write-failed");
    let mut registry = Registry::default();
    let id = uuid::Uuid::new_v4().to_string();
    let operation = registry
      .begin(
        dir.path().to_path_buf(),
        Some(id.clone()),
        CompletedOperationsRead::Absent,
      )
      .expect("the first restore is admitted");
    operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("rtwiki.pre-restore-x.sqlite"),
    }));
    let data_dir = registry.prepare_finish(&operation).expect("prepared");
    // A directory at the temp name makes the atomic write fail.
    std::fs::create_dir(dir.path().join(RESTORE_OPERATIONS_TEMP_FILENAME))
      .expect("block the temp file");
    let detail = persist_completed_id(&data_dir, operation.id()).expect_err("the write fails");
    registry.record_history_failure(detail);
    registry.release_finished(&operation);

    match registry.begin(
      dir.path().to_path_buf(),
      Some(uuid::Uuid::new_v4().to_string()),
      CompletedOperationsRead::Absent,
    ) {
      Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
      other => panic!("a failed history write must refuse the next restore: {other:?}"),
    }
    // The recorded id stays refused in memory as well.
    match registry.begin(
      dir.path().to_path_buf(),
      Some(id),
      CompletedOperationsRead::Absent,
    ) {
      Err(BeginRestoreError::HistoryUnavailable { .. }) => {}
      other => panic!("{other:?}"),
    }
  }

  /// A timed-out join never detaches the supervisor: the handle stays owned by
  /// the operation, so a later join observes the same task and its outcome.
  #[tokio::test]
  async fn a_timed_out_join_keeps_the_supervisor_for_a_later_join() {
    let dir = TempDir::new("join");
    let operation = RestoreOperation::new(dir.path().to_path_buf());
    let settled = std::sync::Arc::clone(&operation);
    let handle = tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(100)).await;
      settled.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
        pre_restore_path: PathBuf::from("rtwiki.pre-restore-x.sqlite"),
      }));
    });
    operation.adopt_supervisor(handle);

    assert!(
      !operation.join_supervisor(Duration::from_millis(20)).await,
      "the short timeout reports not joined"
    );
    assert!(
      operation.join_supervisor(Duration::from_secs(5)).await,
      "the later join finds the same supervisor"
    );
    assert!(
      operation.settlement().is_some(),
      "and the supervisor's real outcome is recorded"
    );
  }

  /// The completed id is durable before the slot can be reused: a second
  /// restore stays refused until the record was written, so a runtime teardown
  /// right after a successful restore cannot lose the duplicate guard.
  #[tokio::test]
  async fn a_completed_id_is_durable_before_the_slot_is_reusable() {
    let dir = TempDir::new("history-order");
    let id = uuid::Uuid::new_v4().to_string();
    let mut registry = Registry::default();
    let operation = registry
      .begin(
        dir.path().to_path_buf(),
        Some(id.clone()),
        CompletedOperationsRead::Absent,
      )
      .expect("the first restore is admitted");
    operation.settle(RestoreSettlement::Finished(RestoreOutcome::Ok {
      pre_restore_path: PathBuf::from("rtwiki.pre-restore-x.sqlite"),
    }));

    let data_dir = registry.prepare_finish(&operation).expect("prepared");
    // Still owned: a second restore cannot start before the record is written.
    match registry.begin(
      dir.path().to_path_buf(),
      None,
      CompletedOperationsRead::Absent,
    ) {
      Err(BeginRestoreError::Overlapping { .. }) => {}
      other => panic!("the slot must not be reusable yet: {other:?}"),
    }

    persist_completed_id(&data_dir, operation.id()).expect("durable");
    registry.release_finished(&operation);

    // Now the record exists and the slot is reusable; the duplicate is refused.
    match registry.begin(
      dir.path().to_path_buf(),
      Some(id),
      CompletedOperationsRead::Absent,
    ) {
      Err(BeginRestoreError::Duplicate { .. }) => {}
      other => panic!("the duplicate must be refused: {other:?}"),
    }
    let next = registry
      .begin(
        dir.path().to_path_buf(),
        None,
        CompletedOperationsRead::Absent,
      )
      .expect("the slot is reusable");
    let _ = registry.prepare_finish(&next);
  }
}
