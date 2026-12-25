/// The durable stage of one restore operation.
///
/// `NeedsRecovery` is terminal for the operation's own execution but still
/// **unresolved** for startup: it waits for the operator, so it keeps deciding
/// the reconciliation matrix instead of becoming history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerStage {
  /// The request was accepted and recorded before the 202.
  Accepted,
  /// The private candidate was staged and validated.
  Staged,
  /// The live database is being preserved.
  Preserving,
  /// The staged candidate is being copied into the live database.
  Restoring,
  /// The copy committed; the live database is being verified.
  Verifying,
  /// Terminal: the restored generation is committed and verified.
  Succeeded,
  /// Terminal: the restore did not happen and the database is settled.
  Failed,
  /// Terminal for execution, unresolved for startup: the database needs
  /// recovery before RTWiki may serve again.
  NeedsRecovery,
}

impl LedgerStage {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Accepted => "accepted",
      Self::Staged => "staged",
      Self::Preserving => "preserving",
      Self::Restoring => "restoring",
      Self::Verifying => "verifying",
      Self::Succeeded => "succeeded",
      Self::Failed => "failed",
      Self::NeedsRecovery => "needs_recovery",
    }
  }

  pub fn parse(value: &str) -> Option<Self> {
    Some(match value {
      "accepted" => Self::Accepted,
      "staged" => Self::Staged,
      "preserving" => Self::Preserving,
      "restoring" => Self::Restoring,
      "verifying" => Self::Verifying,
      "succeeded" => Self::Succeeded,
      "failed" => Self::Failed,
      "needs_recovery" => Self::NeedsRecovery,
      _ => return None,
    })
  }

  /// Whether the operation no longer decides startup.
  pub const fn is_settled(self) -> bool {
    matches!(self, Self::Succeeded | Self::Failed)
  }

  /// Whether the operation still decides startup: open, or waiting for the
  /// operator's recovery.
  pub const fn is_unresolved(self) -> bool {
    !self.is_settled()
  }
}

impl std::fmt::Display for LedgerStage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// The last durable execution phase of one restore operation, kept in its own
/// column because a terminal write overwrites `stage` with the outcome. Every
/// stage update refreshes it; terminal writes never do.
///
/// It answers one question at startup: did the operation ever reach a
/// destructive step? A failure before [`Self::Preserving`] leaves the original
/// database untouched, so a provably intact original can be settled instead of
/// demanding a recovery artifact that was never recorded. Taking the
/// pre-restore snapshot is not destructive - it reads the live database and
/// writes a new file - so the phase only becomes `Preserving` once that
/// snapshot's exact identity is durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionPhase {
  Accepted,
  Staged,
  Preserving,
  Restoring,
  Verifying,
  /// Exceptional recovery: the destination is being rebuilt from the exact
  /// recorded snapshot. Distinct from [`Self::Restoring`], which is the normal
  /// restore copy.
  Recovering,
}

impl ExecutionPhase {
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Accepted => "accepted",
      Self::Staged => "staged",
      Self::Preserving => "preserving",
      Self::Restoring => "restoring",
      Self::Verifying => "verifying",
      Self::Recovering => "recovering",
    }
  }

  pub fn parse(value: &str) -> Option<Self> {
    Some(match value {
      "accepted" => Self::Accepted,
      "staged" => Self::Staged,
      "preserving" => Self::Preserving,
      "restoring" => Self::Restoring,
      "verifying" => Self::Verifying,
      "recovering" => Self::Recovering,
      _ => return None,
    })
  }

  /// The execution phase a stage update records, if it is an execution stage.
  /// Terminal stages and `needs_recovery` are outcomes, not phases.
  pub fn from_stage(stage: LedgerStage) -> Option<Self> {
    Some(match stage {
      LedgerStage::Accepted => Self::Accepted,
      LedgerStage::Staged => Self::Staged,
      LedgerStage::Preserving => Self::Preserving,
      LedgerStage::Restoring => Self::Restoring,
      LedgerStage::Verifying => Self::Verifying,
      LedgerStage::Succeeded | LedgerStage::Failed | LedgerStage::NeedsRecovery => return None,
    })
  }

  /// Whether the operation had not yet started changing files: the original
  /// database is still exactly as it was.
  pub const fn is_pre_destructive(self) -> bool {
    matches!(self, Self::Accepted | Self::Staged)
  }
}

/// One file of a preserved artifact's manifest: its bare name relative to the
/// data directory, its size and its SHA-256. The manifest is what makes an
/// interrupted quarantine resumable and an unexpected extra file a refusal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManifestEntry {
  pub name: String,
  pub size: u64,
  pub sha256: String,
}

/// One durable restore operation record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOperationRecord {
  pub operation_id: String,
  pub stage: LedgerStage,
  /// The last execution phase before the current stage. Refreshed by every
  /// stage update and never overwritten by a terminal write, so a settled
  /// operation still records how far it got.
  pub phase: ExecutionPhase,
  /// The generation the live database had when the restore was accepted.
  pub original_generation: String,
  /// The generation the staged candidate carries and the restore commits.
  pub restored_generation: String,
  pub candidate_filename: Option<String>,
  /// The planned pre-restore snapshot filename persisted during restore
  /// acceptance before HTTP 202. Distinct from the verified preservation
  /// artifact (`preserved_filename`, `preserved_sha256`, `preserved_size`),
  /// which is recorded only after Step 13 creates and verifies the snapshot.
  /// `None` only for historical v2 records migrated in place.
  pub planned_preserved_filename: Option<String>,
  /// The exact preserved artifact (bare filename) and its identity.
  pub preserved_filename: Option<String>,
  pub preserved_sha256: Option<String>,
  pub preserved_size: Option<u64>,
  /// The quarantine directory (bare filename) an interrupted recovery moves
  /// the current files into, and the file manifest recorded before any move.
  pub quarantine_filename: Option<String>,
  pub manifest: Option<Vec<ManifestEntry>>,
  /// Live-path files preserved into the quarantine's `live-path`
  /// subdirectory during exceptional recovery. They are never deleted.
  pub recovery_manifest: Option<Vec<ManifestEntry>>,
  pub detail: Option<String>,
  pub created_at: String,
  pub updated_at: String,
}

impl RestoreOperationRecord {
  /// A fresh accepted record. `now` is supplied by the caller so tests are
  /// deterministic and the ledger never reads the clock itself.
  pub fn accepted(
    operation_id: String,
    original_generation: String,
    restored_generation: String,
    candidate_filename: Option<String>,
    planned_preserved_filename: Option<String>,
    now: &str,
  ) -> Self {
    Self {
      operation_id,
      stage: LedgerStage::Accepted,
      phase: ExecutionPhase::Accepted,
      original_generation,
      restored_generation,
      candidate_filename,
      planned_preserved_filename,
      preserved_filename: None,
      preserved_sha256: None,
      preserved_size: None,
      quarantine_filename: None,
      manifest: None,
      recovery_manifest: None,
      detail: None,
      created_at: now.to_string(),
      updated_at: now.to_string(),
    }
  }
}

/// A read-only snapshot of the control ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlLedgerSnapshot {
  /// Every retained operation, newest first.
  pub operations: Vec<RestoreOperationRecord>,
}

impl ControlLedgerSnapshot {
  /// The newest operation that still decides startup (`accepted` ..
  /// `needs_recovery`). Only this one is ever matched against the live
  /// generation: consecutive restores form a generation chain.
  pub fn newest_unresolved(&self) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.stage.is_unresolved())
  }

  pub fn find(&self, operation_id: &str) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.operation_id == operation_id)
  }

  /// The newest operation recorded as a successful restore.
  pub fn newest_success(&self) -> Option<&RestoreOperationRecord> {
    self
      .operations
      .iter()
      .find(|operation| operation.stage == LedgerStage::Succeeded)
  }

  pub fn has_history(&self) -> bool {
    !self.operations.is_empty()
  }
}

/// What reading the control ledger found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlLedgerRead {
  /// No ledger file: no restore has ever run under this data directory.
  Absent,
  /// A readable ledger of the supported schema version.
  Ready(ControlLedgerSnapshot),
  /// The file is not a complete ledger of this build (empty, partially
  /// initialized, unknown schema version, wrong journal mode). Treated as
  /// failed-closed state: never an empty history.
  Uninitialized(String),
  /// The file exists but cannot be read (corruption, I/O). The database may
  /// still serve, but restores are disabled until it is resolved.
  Unusable(String),
}

/// Why a ledger write failed. The operation must then settle as needing
/// recovery instead of claiming a durable outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerWriteError(pub String);

impl std::fmt::Display for LedgerWriteError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.0)
  }
}
