//! Recorded-artifact recovery for an interrupted or uncertain restore
//! (ADR-061, plan §3.6 / C2).
//!
//! Startup refuses when the control ledger or live database is unsettled; the
//! desktop shell then runs recorded recovery from here, headless:
//!
//! - Reads the exact preserved artifact recorded for the operation the one
//!   authoritative selection chose in `data/restore-control.sqlite` (never
//!   guessing the newest file by name).
//! - Records a durable quarantine manifest before moving any live files aside
//!   (nothing is deleted), restores the verified recorded snapshot into the
//!   live path through the SQLite Online Backup API, proves the restored
//!   database, and resolves the ledger record atomically.

use super::ledger::{
  inspect_control_ledger, ControlLedger, ControlLedgerRead, ControlLedgerSnapshot, LedgerStage,
  ManifestEntry, RestoreOperationRecord,
};
use super::native::backup_to_fresh_file;
use super::types::with_suffix;
use super::verify::prove_database;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::Logger;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// The complete set of files SQLite associates with the live database: the
/// database, its WAL sidecars, and a rollback journal (a database in rollback
/// mode, or one interrupted mid-transaction, leaves `-journal`). SQLite
/// documents that a database and its hot journal must stay together for
/// automatic crash recovery, so quarantine planning and live-path preservation
/// both use this one set and the files always move together.
const LIVE_DATABASE_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// Subdirectory of the recovery quarantine that preserves live-path files
/// found after the quarantine was verified (the destination of an interrupted
/// recovery). Files there are recorded with their identity and never deleted.
const LIVE_PATH_QUARANTINE_SUBDIR: &str = "live-path";

// (Legacy journal+rename recovery removed from production; the recorded-
// artifact recovery below is the only production path.)

fn timestamp() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// Recorded recovery (C2, plan §3.6)
// ---------------------------------------------------------------------------

/// The exact artifact the control ledger recorded for the operation the one
/// authoritative selection chose. Nothing here is inferred from directory
/// listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRecovery {
  pub operation_id: String,
  pub preserved_filename: String,
  pub preserved_sha256: String,
  pub preserved_size: u64,
  /// The generation the preserved snapshot must carry (the original `O`).
  pub expected_generation: String,
  pub quarantine_filename: Option<String>,
  pub manifest: Option<Vec<ManifestEntry>>,
}

/// Whether one unresolved operation records that its recovery has started or
/// is pending: an unfinished quarantine, or a `needs_recovery` outcome whose
/// last phase may already have been destructive or which recorded an artifact.
///
/// A pre-destructive `needs_recovery` operation with no artifact is
/// deliberately not evidence: the matrix settles it as an unsuccessful restore
/// when the original database proves intact, and recovery has nothing recorded
/// to restore.
fn carries_recovery_evidence(operation: &RestoreOperationRecord) -> bool {
  let quarantine_unfinished =
    operation.quarantine_filename.is_some() || operation.manifest.is_some();
  let recovery_pending = operation.stage == LedgerStage::NeedsRecovery
    && (operation.recovery_manifest.is_some()
      || !operation.phase.is_pre_destructive()
      || operation.preserved_filename.is_some());
  quarantine_unfinished || recovery_pending
}

/// The one authoritative recovery selection over a ledger snapshot: the
/// unresolved operation whose recovery must run before the live database may
/// be opened. Startup reconciliation, the recovery dialog and recovery
/// execution all derive their operation from this function (or from the
/// operation id it produced), so they can never disagree.
///
/// Every unresolved operation is inspected, not only the newest: an older
/// row's unfinished quarantine still pinned live files byte-for-byte. Several
/// operations with recovery evidence are ambiguous - nothing safely orders
/// their preserved snapshots - so the selection refuses instead of guessing.
pub fn select_recovery_operation(
  snapshot: &ControlLedgerSnapshot,
) -> Result<Option<&RestoreOperationRecord>, String> {
  let mut candidates = snapshot
    .operations
    .iter()
    .filter(|operation| operation.stage.is_unresolved())
    .filter(|operation| carries_recovery_evidence(operation));
  let Some(selected) = candidates.next() else {
    return Ok(None);
  };
  let others: Vec<&str> = candidates
    .map(|operation| operation.operation_id.as_str())
    .collect();
  if others.is_empty() {
    return Ok(Some(selected));
  }
  let mut ids = vec![selected.operation_id.as_str()];
  ids.extend(others);
  Err(format!(
    "more than one unresolved restore operation records recovery evidence ({}); refusing to guess which preserved database to recover",
    ids.join(", ")
  ))
}

/// The recorded preserved identity of one operation. `Err` when the record
/// does not carry the full artifact identity (filename, SHA-256 and byte size):
/// recovery then refuses rather than selecting another file.
fn recorded_identity(operation: &RestoreOperationRecord) -> Result<RecordedRecovery, String> {
  match (
    &operation.preserved_filename,
    &operation.preserved_sha256,
    operation.preserved_size,
  ) {
    (Some(preserved_filename), Some(preserved_sha256), Some(preserved_size)) => {
      Ok(RecordedRecovery {
        operation_id: operation.operation_id.clone(),
        preserved_filename: preserved_filename.clone(),
        preserved_sha256: preserved_sha256.clone(),
        preserved_size,
        expected_generation: operation.original_generation.clone(),
        quarantine_filename: operation.quarantine_filename.clone(),
        manifest: operation.manifest.clone(),
      })
    }
    _ => Err(format!(
      "restore operation {} is unresolved but recorded no complete preserved database identity",
      operation.operation_id
    )),
  }
}

/// Reads the recorded recovery plan for the operation the one authoritative
/// selection chose. `Err` when the ledger cannot be trusted, the selection is
/// ambiguous, or the selected operation does not record the full preserved
/// artifact identity: recovery then refuses rather than selecting another file.
pub fn recorded_recovery(data_dir: &Path) -> Result<Option<RecordedRecovery>, String> {
  match inspect_control_ledger(data_dir) {
    ControlLedgerRead::Absent => Ok(None),
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => Err(format!(
      "the restore control ledger cannot be read ({detail}); recovery refuses to guess"
    )),
    ControlLedgerRead::Ready(snapshot) => match select_recovery_operation(&snapshot)? {
      Some(operation) => recorded_identity(operation).map(Some),
      None => Ok(None),
    },
  }
}

/// The recorded recovery identity of exactly `operation_id` - the operation
/// startup's decision named (or the dialog's selection produced). Execution is
/// handed that id and reads it by id; it never selects again, so a ledger that
/// changed since the dialog cannot redirect recovery to another snapshot.
pub fn recorded_recovery_for(
  data_dir: &Path,
  operation_id: &str,
) -> Result<RecordedRecovery, String> {
  match inspect_control_ledger(data_dir) {
    ControlLedgerRead::Absent => Err(format!(
      "restore operation {operation_id} is not recorded; refusing to recover a different database"
    )),
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => Err(format!(
      "the restore control ledger cannot be read ({detail}); recovery refuses to guess"
    )),
    ControlLedgerRead::Ready(snapshot) => {
      let operation = snapshot.find(operation_id).ok_or_else(|| {
        format!(
          "restore operation {operation_id} is not recorded; refusing to recover a different database"
        )
      })?;
      if !operation.stage.is_unresolved() {
        return Err(format!(
          "restore operation {operation_id} is already settled ({})",
          operation.stage
        ));
      }
      recorded_identity(operation)
    }
  }
}

/// Recovers the exact recorded database of `operation_id` (plan §3.6):
/// quarantine the current files file by file against a durable manifest, verify
/// the quarantine, then restore the recorded snapshot into the destination
/// through the Backup API. Interruption at any step resumes from the same
/// recorded artifacts; another preserved file is never selected.
///
/// Returns the preserved artifact that was restored.
pub fn recover_recorded_database(
  data_dir: &Path,
  operation_id: &str,
  logger: &dyn Logger,
) -> Result<PathBuf, String> {
  let plan = recorded_recovery_for(data_dir, operation_id)?;
  let ledger = ControlLedger::open_existing(data_dir)?;
  let preserved = data_dir.join(&plan.preserved_filename);
  // 1. Verify exact recorded identity (filename, byte size, SHA-256) and full
  //    database proof before moving or restoring anything (C2).
  let (actual_size, actual_sha256) =
    super::file_ops::file_size_and_sha256(&preserved).map_err(|err| {
      format!("the recorded preserved database cannot be read ({err}); nothing was changed")
    })?;
  if actual_size != plan.preserved_size || actual_sha256 != plan.preserved_sha256 {
    return Err(format!(
      "the recorded preserved database {} does not match its recorded size/SHA-256 identity; nothing was changed",
      plan.preserved_filename
    ));
  }
  prove_database(&preserved, &[plan.expected_generation.as_str()], logger).map_err(|detail| {
    format!("the recorded preserved database did not verify ({detail}); nothing was changed")
  })?;

  // 2. The quarantine location and file list are durable before the first move.
  //    A half-recorded quarantine state fails closed instead of overwriting.
  let (quarantine_name, manifest) = match (plan.quarantine_filename, plan.manifest) {
    (Some(name), Some(manifest)) => (name, manifest),
    (None, None) => {
      let name = format!(
        "rtwiki.restore-quarantine-{}",
        uuid::Uuid::new_v4().simple()
      );
      let manifest = current_live_manifest(data_dir)?;
      ledger
        .record_quarantine(&plan.operation_id, &name, &manifest, &timestamp())
        .map_err(|err| err.0)?;
      (name, manifest)
    }
    (Some(_), None) | (None, Some(_)) => {
      return Err(
        "the recovery quarantine record is incomplete (missing name or manifest); refusing to overwrite it"
          .to_string(),
      );
    }
  };
  let quarantine = data_dir.join(&quarantine_name);
  std::fs::create_dir_all(&quarantine)
    .map_err(|err| format!("the recovery quarantine cannot be created: {err}"))?;

  // 3/4. File by file, resuming: a file already in the quarantine with its
  // recorded identity is kept, a missing one is moved, and an unexpected extra
  // file is always refused by `verify_manifest` (even on resume).
  if !manifest_complete(&quarantine, &manifest)? {
    quarantine_files(data_dir, &quarantine, &manifest)?;
  }
  verify_manifest(&quarantine, &manifest)?;

  // 5. Now that `verify_manifest` proved the original live files are safely
  //    quarantined, enter the distinct recovery phase and preserve every file
  //    still at the live path (an interrupted attempt's destination) into the
  //    quarantine's `live-path` subdirectory. A phase marker alone never
  //    authorizes deletion: these files are moved with a recorded identity,
  //    never removed, so the Backup API copy runs over an empty destination and
  //    stays idempotent across crashes. Never skip restoration based on an
  //    existing file that merely happens to carry generation O (H2).
  let live = data_dir.join(DATABASE_FILENAME);
  preserve_live_path_files(&ledger, &plan.operation_id, data_dir, &quarantine)?;
  restore_snapshot_into(&preserved, &live)?;
  prove_database(&live, &[plan.expected_generation.as_str()], logger).map_err(|detail| {
    format!("the recovered database did not verify ({detail}); the recovery record is kept")
  })?;

  // 7. Clear the recovery marker atomically: the operation becomes terminal
  // unsuccessful (the original generation is back).
  ledger
    .resolve_terminal(
      &plan.operation_id,
      LedgerStage::Failed,
      Some("recovered the recorded database at startup"),
      &timestamp(),
    )
    .map_err(|err| {
      format!(
        "the recovered database is live but its outcome could not be recorded ({}); restart RTWiki",
        err.0
      )
    })?;
  logger.info(
    &format!(
      "Recovered restore operation {} from its recorded database",
      plan.operation_id
    ),
    &[],
  );
  Ok(preserved)
}

/// The manifest of the files that would be quarantined now: every existing
/// live database file with its exact identity. The complete associated set
/// (database, WAL, shared memory and rollback journal) is included, so a hot
/// journal always moves into the quarantine together with its database.
fn current_live_manifest(data_dir: &Path) -> Result<Vec<ManifestEntry>, String> {
  let live = data_dir.join(DATABASE_FILENAME);
  file_manifest(
    LIVE_DATABASE_SUFFIXES
      .iter()
      .map(|suffix| with_suffix(&live, suffix))
      .filter(|path| path.is_file()),
  )
}

/// The exact identity (bare name, size, SHA-256) of each given file.
fn file_manifest(files: impl IntoIterator<Item = PathBuf>) -> Result<Vec<ManifestEntry>, String> {
  let mut manifest = Vec::new();
  for path in files {
    let (size, sha256) = super::file_ops::file_size_and_sha256(&path)
      .map_err(|err| format!("{} cannot be hashed: {err}", path.display()))?;
    manifest.push(ManifestEntry {
      name: path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default(),
      size,
      sha256,
    });
  }
  Ok(manifest)
}

/// A name in `directory` that does not exist yet: the source's name, then
/// `name.1`, `name.2`, ... so a second leftover generation never overwrites the
/// first preserved one.
fn unique_preserved_name(directory: &Path, source: &Path) -> String {
  let base = source
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
  let mut name = base.clone();
  let mut counter = 1;
  while directory.join(&name).exists() {
    name = format!("{base}.{counter}");
    counter += 1;
  }
  name
}

/// Preserves every file left at the live path into `quarantine/live-path`,
/// then records the exceptional-recovery phase with the exact identity of
/// everything preserved. Nothing is deleted: a file that cannot be moved
/// refuses the recovery, and a crash between a move and the record is adopted
/// by identity on the next attempt.
fn preserve_live_path_files(
  ledger: &ControlLedger,
  operation_id: &str,
  data_dir: &Path,
  quarantine: &Path,
) -> Result<(), String> {
  let subdir = quarantine.join(LIVE_PATH_QUARANTINE_SUBDIR);
  std::fs::create_dir_all(&subdir)
    .map_err(|err| format!("the recovery live-path quarantine cannot be created: {err}"))?;
  let live = data_dir.join(DATABASE_FILENAME);
  // The same complete associated set as the quarantine plan: a rollback
  // journal left beside the freshly restored database could be replayed over
  // it on the next open.
  for suffix in LIVE_DATABASE_SUFFIXES {
    let source = with_suffix(&live, suffix);
    if !source.exists() {
      continue;
    }
    if !source.is_file() {
      return Err(format!(
        "the live-path entry {} is not a file; refusing to recover over it (nothing was deleted)",
        source.display()
      ));
    }
    let name = unique_preserved_name(&subdir, &source);
    std::fs::rename(&source, subdir.join(&name)).map_err(|err| {
      format!(
        "the live-path file {} could not be preserved into the quarantine ({err}); nothing was deleted",
        source.display()
      )
    })?;
  }
  let entries = file_manifest(
    std::fs::read_dir(&subdir)
      .map_err(|err| format!("the recovery live-path quarantine cannot be listed: {err}"))?
      .flatten()
      .map(|entry| entry.path()),
  )?;
  let recorded = ledger
    .record_recovery(operation_id, &entries, &timestamp())
    .map_err(|err| err.0)?;
  verify_preserved_files(&subdir, &recorded)
}

/// Every recorded preserved file is present with its recorded identity, and
/// the `live-path` quarantine holds nothing that was not recorded.
fn verify_preserved_files(directory: &Path, manifest: &[ManifestEntry]) -> Result<(), String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    let (size, sha256) = super::file_ops::file_size_and_sha256(&path).map_err(|err| {
      format!(
        "the preserved live-path file {} is missing ({err})",
        entry.name
      )
    })?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the preserved live-path file {} does not match its recorded identity",
        entry.name
      ));
    }
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  for entry in std::fs::read_dir(directory)
    .map_err(|err| format!("the recovery live-path quarantine cannot be listed: {err}"))?
    .flatten()
  {
    let name = entry.file_name().to_string_lossy().into_owned();
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery live-path quarantine holds an unrecorded file ({name})"
      ));
    }
  }
  Ok(())
}

/// Whether every manifest file is already in `directory` with its recorded
/// identity (an interrupted quarantine that completed its moves).
fn manifest_complete(directory: &Path, manifest: &[ManifestEntry]) -> Result<bool, String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    if !path.is_file() {
      return Ok(false);
    }
    let (size, sha256) = super::file_ops::file_size_and_sha256(&path)
      .map_err(|err| format!("a quarantined file cannot be hashed: {err}"))?;
    if size != entry.size || sha256 != entry.sha256 {
      return Ok(false);
    }
  }
  Ok(true)
}

/// Moves each manifest file from the data directory into the quarantine:
/// already-present files are kept, missing ones are moved, and a source whose
/// identity is not the recorded one is refused (never quarantine a different
/// file). Extra files in the quarantine are refused.
fn quarantine_files(
  data_dir: &Path,
  quarantine: &Path,
  manifest: &[ManifestEntry],
) -> Result<(), String> {
  for entry in manifest {
    let target = quarantine.join(&entry.name);
    if target.is_file() {
      continue;
    }
    let source = data_dir.join(&entry.name);
    if !source.is_file() {
      return Err(format!(
        "the recorded file {} is missing from both the data directory and the quarantine",
        entry.name
      ));
    }
    let (size, sha256) = super::file_ops::file_size_and_sha256(&source)
      .map_err(|err| format!("a live database file cannot be hashed: {err}"))?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the live file {} changed since the quarantine was planned; refusing to move it",
        entry.name
      ));
    }
    std::fs::rename(&source, &target).map_err(|err| {
      format!(
        "the live file {} could not be quarantined: {err}",
        entry.name
      )
    })?;
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  let entries = std::fs::read_dir(quarantine)
    .map_err(|err| format!("the recovery quarantine cannot be listed: {err}"))?;
  for entry in entries.flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    // The live-path subdirectory is verified against its own recorded
    // manifest; it is never part of the quarantine manifest.
    if name == LIVE_PATH_QUARANTINE_SUBDIR {
      continue;
    }
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery quarantine holds an unexpected file ({name}) that is not in the recorded manifest"
      ));
    }
  }
  Ok(())
}

/// Every recorded file is present with its recorded size and hash, and no
/// unexpected extra files exist in the quarantine directory (checked even when
/// resuming an already-complete quarantine).
fn verify_manifest(directory: &Path, manifest: &[ManifestEntry]) -> Result<(), String> {
  for entry in manifest {
    let path = directory.join(&entry.name);
    let (size, sha256) = super::file_ops::file_size_and_sha256(&path).map_err(|err| {
      format!(
        "the quarantine does not hold the recorded file {} ({err})",
        entry.name
      )
    })?;
    if size != entry.size || sha256 != entry.sha256 {
      return Err(format!(
        "the quarantine file {} does not match its recorded identity",
        entry.name
      ));
    }
  }
  let recorded: Vec<&str> = manifest.iter().map(|entry| entry.name.as_str()).collect();
  let entries = std::fs::read_dir(directory)
    .map_err(|err| format!("the recovery quarantine cannot be listed: {err}"))?;
  for entry in entries.flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    // The live-path subdirectory is verified against its own recorded
    // manifest; it is never part of the quarantine manifest.
    if name == LIVE_PATH_QUARANTINE_SUBDIR {
      continue;
    }
    if !recorded.contains(&name.as_str()) {
      return Err(format!(
        "the recovery quarantine holds an unexpected file ({name}) that is not in the recorded manifest"
      ));
    }
  }
  Ok(())
}

/// Restores `preserved` into `destination` through the Backup API. The
/// destination is opened (or created) but never deleted: an interrupted
/// attempt's file is overwritten transactionally.
fn restore_snapshot_into(preserved: &Path, destination: &Path) -> Result<(), String> {
  let source = Connection::open_with_flags(preserved, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .map_err(|err| format!("the recorded database cannot be opened: {err}"))?;
  backup_to_fresh_file(
    &source,
    destination,
    std::time::Duration::from_millis(crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS),
    "the recovery destination",
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::core::db::DbWorker;
  use crate::core::logging::create_console_logger;
  use crate::features::backup::restore_service::generation::GenerationState;
  use crate::features::backup::restore_service::ledger::{ControlLedger, RestoreOperationRecord};
  use crate::features::backup::restore_service::native::live_generation;

  const OPERATION_ID: &str = "11111111-1111-4111-8111-111111111111";

  struct TempDir(PathBuf);

  impl TempDir {
    fn new(label: &str) -> Self {
      let dir =
        std::env::temp_dir().join(format!("rtwiki-recovery-{label}-{}", uuid::Uuid::new_v4()));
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

  fn console() -> crate::core::logging::SharedLogger {
    create_console_logger()
  }

  async fn make_database(dir: &Path, title: &str) -> DbWorker {
    let worker = DbWorker::start_blocking(
      dir.join(DATABASE_FILENAME),
      dir.join("attachments"),
      console(),
    )
    .expect("worker starts");
    let title = title.to_string();
    worker
      .submit(move |conn| {
        conn.execute(
          "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
           VALUES (?1, ?2, 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
          rusqlite::params![title, title],
        )?;
        Ok(())
      })
      .await
      .expect("seed page");
    worker
  }

  /// Builds a migrated database at the live path, writes `generation` into it,
  /// closes it and renames it to `preserved`.
  async fn make_preserved(dir: &Path, title: &str, generation: &str, preserved: &Path) {
    let worker = make_database(dir, title).await;
    let generation = generation.to_string();
    worker
      .submit(move |conn| {
        crate::features::settings::repo::write_generation_core(conn, &generation)
          .map_err(|err| crate::core::error::CoreError::Config(err.to_string()))?;
        Ok(())
      })
      .await
      .expect("generation");
    let close = worker.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    std::fs::rename(dir.join(DATABASE_FILENAME), preserved).expect("preserve");
  }

  fn unresolved_record(preserved: &Path, original: &str, restored: &str) -> RestoreOperationRecord {
    let mut record = RestoreOperationRecord::accepted(
      OPERATION_ID.to_string(),
      original.to_string(),
      restored.to_string(),
      Some("rtwiki-backup-daily".to_string()),
      "2026-01-01T00:00:00.000Z",
    );
    let (size, sha256) =
      super::super::file_ops::file_size_and_sha256(preserved).expect("preserved identity");
    record.stage = LedgerStage::NeedsRecovery;
    // The preserved identity is recorded after the preserving step; the
    // ledger contract refuses it at an earlier phase.
    record.phase = super::super::ExecutionPhase::Preserving;
    record.preserved_filename = preserved
      .file_name()
      .map(|name| name.to_string_lossy().into_owned());
    record.preserved_sha256 = Some(sha256);
    record.preserved_size = Some(size);
    record
  }

  async fn live_title(dir: &Path) -> String {
    let worker = DbWorker::start_blocking(
      dir.join(DATABASE_FILENAME),
      dir.join("attachments"),
      console(),
    )
    .expect("live opens");
    let title: String = worker
      .submit(|conn| Ok(conn.query_row("SELECT title FROM pages", [], |row| row.get(0))?))
      .await
      .expect("read");
    let close = worker.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    title
  }

  /// E6: the exact recorded artifact is restored even when a lexicographically
  /// newer preserved file exists.
  #[tokio::test]
  async fn e6_recovery_uses_the_recorded_artifact_not_a_newer_preserved_file() {
    let dir = TempDir::new("e6");
    let recorded = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    let newer = dir
      .path()
      .join("rtwiki.pre-restore-2026-06-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &recorded).await;
    make_preserved(dir.path(), "Newer", "generation-newer", &newer).await;
    assert!(newer > recorded, "the decoy is the newest by name");

    let ledger = ControlLedger::open(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &recorded,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("recovery runs");
    assert_eq!(recovered, recorded);
    assert_eq!(
      live_generation(&dir.path().join(DATABASE_FILENAME)),
      GenerationState::Value("generation-recorded".to_string())
    );
    assert_eq!(live_title(dir.path()).await, "Recorded");
    // The decoy is untouched and the operation is terminal.
    assert!(newer.exists());
    let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
    assert_eq!(operation.stage, LedgerStage::Failed);
  }

  /// A quarantine interrupted after it moved the live database (and after a
  /// replacement destination was created) resumes from its manifest instead of
  /// failing its own comparison, then restores the recorded snapshot.
  #[tokio::test]
  async fn a_quarantine_resumes_after_the_destination_was_created() {
    let dir = TempDir::new("resume");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    // The current live database, a valid different one.
    let worker = make_database(dir.path(), "Current").await;
    let close = worker.close(std::time::Duration::from_secs(10)).await;
    assert!(close.closed, "{close:?}");
    let live = dir.path().join(DATABASE_FILENAME);
    let partial_source = dir.path().join("partial-source.sqlite");
    std::fs::copy(&live, &partial_source).expect("keep a partial source");

    let ledger = ControlLedger::open(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&live).expect("identity");
    let manifest = vec![ManifestEntry {
      name: DATABASE_FILENAME.to_string(),
      size,
      sha256,
    }];
    let quarantine_name = "rtwiki.restore-quarantine-resume";
    ledger
      .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
      .expect("plan");

    // The interrupted attempt: the live file is already quarantined and a
    // replacement destination exists at the live path.
    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
    std::fs::copy(&partial_source, &live).expect("partial destination");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("the manifest comparison resumes");
    assert_eq!(recovered, preserved);
    // The quarantined database is kept, and the destination is the recorded one.
    assert!(quarantine.join(DATABASE_FILENAME).is_file());
    assert_eq!(
      live_generation(&live),
      GenerationState::Value("generation-recorded".to_string())
    );
    assert_eq!(live_title(dir.path()).await, "Recorded");
    // R6: the interrupted attempt's destination was preserved with its exact
    // bytes instead of being deleted.
    assert_eq!(
      std::fs::read(
        quarantine
          .join(LIVE_PATH_QUARANTINE_SUBDIR)
          .join(DATABASE_FILENAME)
      )
      .expect("the partial destination is preserved"),
      std::fs::read(&partial_source).expect("partial bytes")
    );
  }

  /// R6: files at the live path that no record proved are preserved with their
  /// recorded identity, never deleted, and the recorded snapshot is still the
  /// one restored.
  #[tokio::test]
  async fn r6_an_unexpected_live_path_file_is_preserved_not_deleted() {
    let dir = TempDir::new("r6-preserve");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let worker = make_database(dir.path(), "Unexpected").await;
    assert!(
      worker
        .close(std::time::Duration::from_secs(10))
        .await
        .closed
    );
    let live = dir.path().join(DATABASE_FILENAME);

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    // The quarantine records the files present now; the rogue files below
    // appear afterwards, as an interrupted attempt's destination would.
    let manifest = current_live_manifest(dir.path()).expect("live manifest");
    let quarantine_name = "rtwiki.restore-quarantine-r6";
    ledger
      .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
      .expect("plan");
    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    for entry in &manifest {
      std::fs::rename(dir.path().join(&entry.name), quarantine.join(&entry.name))
        .expect("quarantined");
    }
    let rogue_destination = b"a destination no record proved".to_vec();
    std::fs::write(&live, &rogue_destination).expect("rogue destination");
    std::fs::write(with_suffix(&live, "-wal"), b"rogue wal").expect("rogue wal");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("recovery runs");
    assert_eq!(recovered, preserved);

    // Both rogue files are preserved byte for byte - nothing was deleted.
    let live_path_quarantine = quarantine.join(LIVE_PATH_QUARANTINE_SUBDIR);
    assert_eq!(
      std::fs::read(live_path_quarantine.join(DATABASE_FILENAME)).expect("preserved destination"),
      rogue_destination
    );
    assert_eq!(
      std::fs::read(live_path_quarantine.join(format!("{DATABASE_FILENAME}-wal")))
        .expect("preserved wal"),
      b"rogue wal"
    );
    // The recorded snapshot is the live database again.
    assert_eq!(
      live_generation(&live),
      GenerationState::Value("generation-recorded".to_string())
    );
    assert_eq!(live_title(dir.path()).await, "Recorded");
    // The recovery phase is durable, and the terminal settlement never
    // overwrites it.
    let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
    assert_eq!(operation.stage, LedgerStage::Failed);
    assert_eq!(
      operation.phase,
      crate::features::backup::restore_service::ExecutionPhase::Recovering
    );
  }

  /// R6: a rollback journal left at the live path is preserved with its
  /// recorded identity like every other live-path file. Left beside the
  /// freshly restored database it could be replayed over it on the next open.
  #[tokio::test]
  async fn r6_a_rollback_journal_at_the_live_path_is_preserved_and_recorded() {
    let dir = TempDir::new("r6-journal");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let worker = make_database(dir.path(), "Current").await;
    assert!(
      worker
        .close(std::time::Duration::from_secs(10))
        .await
        .closed
    );
    let live = dir.path().join(DATABASE_FILENAME);

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    let manifest = current_live_manifest(dir.path()).expect("live manifest");
    let quarantine_name = "rtwiki.restore-quarantine-journal";
    ledger
      .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
      .expect("plan");
    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    for entry in &manifest {
      std::fs::rename(dir.path().join(&entry.name), quarantine.join(&entry.name))
        .expect("quarantined");
    }
    // A rollback journal appears at the live path after the quarantine plan.
    let journal = with_suffix(&live, "-journal");
    let journal_bytes = b"hot rollback journal".to_vec();
    std::fs::write(&journal, &journal_bytes).expect("rogue journal");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("recovery runs");
    assert_eq!(recovered, preserved);

    // Preserved byte for byte under the live-path quarantine, and durable in
    // the recovery manifest.
    let preserved_journal = quarantine
      .join(LIVE_PATH_QUARANTINE_SUBDIR)
      .join(format!("{DATABASE_FILENAME}-journal"));
    assert_eq!(
      std::fs::read(&preserved_journal).expect("the journal is preserved"),
      journal_bytes
    );
    assert!(
      !journal.exists(),
      "the journal is moved away from the live path"
    );
    let operation = ledger.find(OPERATION_ID).expect("read").expect("present");
    let recorded = operation
      .recovery_manifest
      .expect("the preserved files are recorded");
    let entry = recorded
      .iter()
      .find(|entry| entry.name == format!("{DATABASE_FILENAME}-journal"))
      .expect("the journal is in the recovery manifest");
    let (size, sha256) =
      super::super::file_ops::file_size_and_sha256(&preserved_journal).expect("identity");
    assert_eq!(entry.size, size);
    assert_eq!(entry.sha256, sha256);
  }

  /// C2: a tampered preserved snapshot carrying the same generation `O` and
  /// valid schema is rejected by exact size/SHA-256 verification before
  /// moving or restoring anything.
  #[tokio::test]
  async fn c2_recovery_rejects_tampered_preserved_snapshot_with_same_generation() {
    let dir = TempDir::new("c2-tampered");
    let recorded = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    let decoy = dir.path().join("rtwiki.pre-restore-decoy.sqlite");
    make_preserved(dir.path(), "Original", "generation-same", &recorded).await;
    make_preserved(
      dir.path(),
      "Tampered-Different-Notes",
      "generation-same",
      &decoy,
    )
    .await;

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &recorded,
        "generation-same",
        "generation-restored",
      ))
      .expect("record");

    // Replace the recorded file with the decoy carrying the exact same generation.
    std::fs::copy(&decoy, &recorded).expect("overwrite with decoy");

    let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect_err("tampered preserved file must be rejected");
    assert!(
      err.contains("size/SHA-256"),
      "expected size/SHA-256 mismatch error, got: {err}"
    );
    assert!(
      !dir.path().join(DATABASE_FILENAME).exists(),
      "nothing was restored on hash mismatch"
    );
  }

  /// H2: an unexpected extra file inside an already-complete quarantine
  /// directory is refused even on resume.
  #[tokio::test]
  async fn h2_recovery_rejects_unexpected_extra_file_in_completed_quarantine() {
    let dir = TempDir::new("h2-extra");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let worker = make_database(dir.path(), "Current").await;
    assert!(
      worker
        .close(std::time::Duration::from_secs(10))
        .await
        .closed
    );
    let live = dir.path().join(DATABASE_FILENAME);
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&live).expect("identity");

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    let quarantine_name = "rtwiki.restore-quarantine-extra";
    ledger
      .record_quarantine(
        OPERATION_ID,
        quarantine_name,
        &[ManifestEntry {
          name: DATABASE_FILENAME.to_string(),
          size,
          sha256,
        }],
        "t",
      )
      .expect("plan");

    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
    std::fs::write(quarantine.join("unexpected-extra.bin"), b"rogue").expect("extra file");

    let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect_err("unexpected file in completed quarantine must fail closed");
    assert!(
      err.contains("unexpected file"),
      "expected unexpected-file refusal, got: {err}"
    );
  }

  /// H2: a half-recorded quarantine state (`quarantine_filename` set with
  /// `manifest` NULL) fails closed instead of overwriting the prior record.
  #[tokio::test]
  async fn h2_recovery_rejects_half_recorded_quarantine_plan() {
    let dir = TempDir::new("h2-half");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    let rec = unresolved_record(&preserved, "generation-recorded", "generation-restored");
    ledger.record_accepted(&rec).expect("record");
    // A half-recorded quarantine state (`quarantine_filename` set with
    // `manifest` NULL) is refused at read. `record_accepted` refuses such a
    // record, so the illegal row is injected directly.
    {
      let conn = super::super::ledger::open_control_connection(
        &super::super::ledger::control_ledger_path(dir.path()),
        true,
      )
      .expect("connection");
      conn
        .execute(
          "UPDATE restore_operations SET quarantine_filename = ?1 WHERE operation_id = ?2",
          rusqlite::params!["rtwiki.restore-quarantine-partial", rec.operation_id],
        )
        .expect("half-recorded plan");
    }

    let err = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect_err("half-recorded quarantine must fail closed");
    assert!(
      err.contains("quarantine"),
      "expected a quarantine refusal, got: {err}"
    );
  }

  /// H2: if Step 5 crashed leaving corrupt bytes and a stale `-wal` at the
  /// live path after quarantine completed, retry clears them idempotently and
  /// restores the verified preserved snapshot.
  #[tokio::test]
  async fn h2_recovery_resumes_idempotently_over_corrupt_step5_leftover() {
    let dir = TempDir::new("h2-step5");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let worker = make_database(dir.path(), "Current").await;
    assert!(
      worker
        .close(std::time::Duration::from_secs(10))
        .await
        .closed
    );
    let live = dir.path().join(DATABASE_FILENAME);
    let (size, sha256) = super::super::file_ops::file_size_and_sha256(&live).expect("identity");

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    let quarantine_name = "rtwiki.restore-quarantine-step5";
    ledger
      .record_quarantine(
        OPERATION_ID,
        quarantine_name,
        &[ManifestEntry {
          name: DATABASE_FILENAME.to_string(),
          size,
          sha256,
        }],
        "t",
      )
      .expect("plan");

    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
    // Simulate a crashed Step 5 leaving corrupt garbage + stale WAL sidecar.
    std::fs::write(&live, b"truncated corrupt partial").expect("corrupt live");
    std::fs::write(with_suffix(&live, "-wal"), b"stale wal").expect("stale wal");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("Step 5 retry clears corrupt leftover");
    assert_eq!(recovered, preserved);
    assert_eq!(live_title(dir.path()).await, "Recorded");
    assert_eq!(
      ledger
        .find(OPERATION_ID)
        .expect("read")
        .expect("present")
        .stage,
      LedgerStage::Failed
    );
  }

  /// A rollback journal present when the quarantine is planned is part of the
  /// same associated file set as its database: it moves into the quarantine
  /// with it, never into a separate directory. SQLite needs the pair together
  /// for automatic crash recovery, so the preserved database would be
  /// incomplete with its hot journal left behind.
  #[tokio::test]
  async fn a_hot_journal_at_quarantine_time_moves_with_its_database() {
    let dir = TempDir::new("journal-together");
    let preserved = dir
      .path()
      .join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite");
    make_preserved(dir.path(), "Recorded", "generation-recorded", &preserved).await;

    let worker = make_database(dir.path(), "Current").await;
    assert!(
      worker
        .close(std::time::Duration::from_secs(10))
        .await
        .closed
    );
    let live = dir.path().join(DATABASE_FILENAME);
    // A hot rollback journal beside the database: SQLite must recover the pair
    // together, so it may never be separated from its database.
    let journal = with_suffix(&live, "-journal");
    let journal_bytes = b"hot rollback journal".to_vec();
    std::fs::write(&journal, &journal_bytes).expect("hot journal");

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    ledger
      .record_accepted(&unresolved_record(
        &preserved,
        "generation-recorded",
        "generation-restored",
      ))
      .expect("record");
    let manifest = current_live_manifest(dir.path()).expect("live manifest");
    assert!(
      manifest
        .iter()
        .any(|entry| entry.name == format!("{DATABASE_FILENAME}-journal")),
      "the quarantine plan includes the journal"
    );
    let quarantine_name = "rtwiki.restore-quarantine-journal-together";
    ledger
      .record_quarantine(OPERATION_ID, quarantine_name, &manifest, "t")
      .expect("plan");

    let recovered = recover_recorded_database(dir.path(), OPERATION_ID, console().as_ref())
      .expect("recovery runs");
    assert_eq!(recovered, preserved);

    let quarantine = dir.path().join(quarantine_name);
    assert_eq!(
      std::fs::read(quarantine.join(format!("{DATABASE_FILENAME}-journal")))
        .expect("the journal is quarantined with its database"),
      journal_bytes
    );
    assert!(quarantine.join(DATABASE_FILENAME).is_file());
    assert!(!journal.exists(), "the journal left the live path");
    // It was part of the first quarantine plan, not the later live-path pass.
    assert!(
      !quarantine
        .join(LIVE_PATH_QUARANTINE_SUBDIR)
        .join(format!("{DATABASE_FILENAME}-journal"))
        .exists(),
      "the journal moved with its database, not separately"
    );
    assert_eq!(
      live_generation(&live),
      GenerationState::Value("generation-recorded".to_string())
    );
  }

  /// Two unresolved operations with recovery evidence are ambiguous: the
  /// selection refuses instead of ordering them, and the dialog therefore has
  /// no operation to offer. An exact operation id (which only startup can
  /// name) is still read by id rather than reselected.
  #[tokio::test]
  async fn several_operations_with_recovery_evidence_are_refused_as_ambiguous() {
    let dir = TempDir::new("ambiguous");
    let first = dir.path().join("rtwiki.pre-restore-first.sqlite");
    let second = dir.path().join("rtwiki.pre-restore-second.sqlite");
    make_preserved(dir.path(), "First", "generation-first", &first).await;
    make_preserved(dir.path(), "Second", "generation-second", &second).await;

    let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
    let mut first_record = unresolved_record(&first, "generation-first", "generation-a");
    first_record.operation_id = OPERATION_ID.to_string();
    ledger.record_accepted(&first_record).expect("first record");
    ledger
      .record_quarantine(OPERATION_ID, "rtwiki.restore-quarantine-first", &[], "t")
      .expect("first quarantine");
    let mut second_record = unresolved_record(&second, "generation-second", "generation-b");
    second_record.operation_id = "22222222-2222-4222-8222-222222222222".to_string();
    ledger
      .record_accepted(&second_record)
      .expect("second record");
    ledger
      .record_quarantine(
        &second_record.operation_id,
        "rtwiki.restore-quarantine-second",
        &[],
        "t",
      )
      .expect("second quarantine");

    let error = recorded_recovery(dir.path()).expect_err("the selection is ambiguous");
    assert!(error.contains(OPERATION_ID), "{error}");
    assert!(error.contains(&second_record.operation_id), "{error}");

    // The exact id is authoritative: execution reads that operation, it never
    // re-runs the selection.
    let exact = recorded_recovery_for(dir.path(), OPERATION_ID).expect("exact id");
    assert_eq!(exact.operation_id, OPERATION_ID);
    assert_eq!(exact.preserved_filename, "rtwiki.pre-restore-first.sqlite");
  }
}
