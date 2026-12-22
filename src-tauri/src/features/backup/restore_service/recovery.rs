//! Recorded-artifact recovery for an interrupted or uncertain restore
//! (ADR-061, plan §3.6 / C2).
//!
//! Startup refuses when the control ledger or live database is unsettled; the
//! desktop shell then runs recorded recovery from here, headless:
//!
//! - Reads the exact preserved artifact recorded for the newest unresolved
//!   operation in `data/restore-control.sqlite` (never guessing the newest
//!   file by name).
//! - Records a durable quarantine manifest before moving any live files aside
//!   (nothing is deleted), restores the verified recorded snapshot into the
//!   live path through the SQLite Online Backup API, proves the restored
//!   database, and resolves the ledger record atomically.

use super::ledger::{
  inspect_control_ledger, ControlLedger, ControlLedgerRead, LedgerStage, ManifestEntry,
};
use super::native::backup_to_fresh_file;
use super::types::with_suffix;
use super::verify::prove_database;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::Logger;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// The sidecars a WAL database may have.
const SIDECARS: [&str; 3] = ["", "-wal", "-shm"];

// (Legacy journal+rename recovery removed from production; the recorded-
// artifact recovery below is the only production path.)

fn timestamp() -> String {
  chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// Recorded recovery (C2, plan §3.6)
// ---------------------------------------------------------------------------

/// The exact artifact the control ledger recorded for the newest unresolved
/// operation. Nothing here is inferred from directory listing.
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

/// Reads the recorded recovery plan. `Err` when the ledger cannot be trusted
/// or does not record the full preserved artifact identity (filename, SHA-256,
/// and byte size): recovery then refuses rather than selecting another file.
pub fn recorded_recovery(data_dir: &Path) -> Result<Option<RecordedRecovery>, String> {
  match inspect_control_ledger(data_dir) {
    ControlLedgerRead::Absent => Ok(None),
    ControlLedgerRead::Unusable(detail) | ControlLedgerRead::Uninitialized(detail) => Err(format!(
      "the restore control ledger cannot be read ({detail}); recovery refuses to guess"
    )),
    ControlLedgerRead::Ready(snapshot) => match snapshot.newest_unresolved() {
      Some(operation) => match (
        &operation.preserved_filename,
        &operation.preserved_sha256,
        operation.preserved_size,
      ) {
        (Some(preserved_filename), Some(preserved_sha256), Some(preserved_size)) => {
          Ok(Some(RecordedRecovery {
            operation_id: operation.operation_id.clone(),
            preserved_filename: preserved_filename.clone(),
            preserved_sha256: preserved_sha256.clone(),
            preserved_size,
            expected_generation: operation.original_generation.clone(),
            quarantine_filename: operation.quarantine_filename.clone(),
            manifest: operation.manifest.clone(),
          }))
        }
        _ => Err(format!(
          "restore operation {} is unresolved but recorded no complete preserved database identity",
          operation.operation_id
        )),
      },
      None => Ok(None),
    },
  }
}

/// Recovers the exact recorded database (plan §3.6): quarantine the current
/// files file by file against a durable manifest, verify the quarantine, then
/// restore the recorded snapshot into the destination through the Backup API.
/// Interruption at any step resumes from the same recorded artifacts; another
/// preserved file is never selected.
///
/// Returns the preserved artifact when a recovery ran, `None` when there is
/// nothing recorded to recover.
pub fn recover_recorded_database(
  data_dir: &Path,
  logger: &dyn Logger,
) -> Result<Option<PathBuf>, String> {
  let Some(plan) = recorded_recovery(data_dir)? else {
    return Ok(None);
  };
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
  //    quarantined, clear any leftover partial/corrupt files at the live path
  //    from an earlier interrupted Step 5 attempt so the Backup API copy is
  //    strictly idempotent across crashes. Never skip restoration based on an
  //    existing file that merely happens to carry generation O (H2).
  let live = data_dir.join(DATABASE_FILENAME);
  for suffix in SIDECARS {
    let path = with_suffix(&live, suffix);
    if path.exists() {
      std::fs::remove_file(&path).map_err(|err| {
        format!(
          "a leftover recovery file ({}) could not be cleared: {err}",
          path.display()
        )
      })?;
    }
  }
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
  Ok(Some(preserved))
}

/// The manifest of the files that would be quarantined now: every existing
/// live database file with its exact identity.
fn current_live_manifest(data_dir: &Path) -> Result<Vec<ManifestEntry>, String> {
  let live = data_dir.join(DATABASE_FILENAME);
  let mut manifest = Vec::new();
  for suffix in SIDECARS {
    let path = with_suffix(&live, suffix);
    if !path.is_file() {
      continue;
    }
    let (size, sha256) = super::file_ops::file_size_and_sha256(&path)
      .map_err(|err| format!("a live database file cannot be hashed: {err}"))?;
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
      "11111111-1111-4111-8111-111111111111".to_string(),
      original.to_string(),
      restored.to_string(),
      Some("rtwiki-backup-daily".to_string()),
      "2026-01-01T00:00:00.000Z",
    );
    let (size, sha256) =
      super::super::file_ops::file_size_and_sha256(preserved).expect("preserved identity");
    record.stage = LedgerStage::NeedsRecovery;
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

    let recovered = recover_recorded_database(dir.path(), console().as_ref())
      .expect("recovery runs")
      .expect("a recovery was recorded");
    assert_eq!(recovered, recorded);
    assert_eq!(
      live_generation(&dir.path().join(DATABASE_FILENAME)),
      GenerationState::Value("generation-recorded".to_string())
    );
    assert_eq!(live_title(dir.path()).await, "Recorded");
    // The decoy is untouched and the operation is terminal.
    assert!(newer.exists());
    let operation = ledger
      .find("11111111-1111-4111-8111-111111111111")
      .expect("read")
      .expect("present");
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
      .record_quarantine(
        "11111111-1111-4111-8111-111111111111",
        quarantine_name,
        &manifest,
        "t",
      )
      .expect("plan");

    // The interrupted attempt: the live file is already quarantined and a
    // replacement destination exists at the live path.
    let quarantine = dir.path().join(quarantine_name);
    std::fs::create_dir_all(&quarantine).expect("quarantine");
    std::fs::rename(&live, quarantine.join(DATABASE_FILENAME)).expect("moved");
    std::fs::copy(&partial_source, &live).expect("partial destination");

    let recovered = recover_recorded_database(dir.path(), console().as_ref())
      .expect("the manifest comparison resumes")
      .expect("a recovery was recorded");
    assert_eq!(recovered, preserved);
    // The quarantined database is kept, and the destination is the recorded one.
    assert!(quarantine.join(DATABASE_FILENAME).is_file());
    assert_eq!(
      live_generation(&live),
      GenerationState::Value("generation-recorded".to_string())
    );
    assert_eq!(live_title(dir.path()).await, "Recorded");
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

    let err = recover_recorded_database(dir.path(), console().as_ref())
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
        "11111111-1111-4111-8111-111111111111",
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

    let err = recover_recorded_database(dir.path(), console().as_ref())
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
    let mut rec = unresolved_record(&preserved, "generation-recorded", "generation-restored");
    rec.quarantine_filename = Some("rtwiki.restore-quarantine-partial".to_string());
    rec.manifest = None;
    ledger.record_accepted(&rec).expect("record");

    let err = recover_recorded_database(dir.path(), console().as_ref())
      .expect_err("half-recorded quarantine must fail closed");
    assert!(
      err.contains("incomplete"),
      "expected incomplete-quarantine refusal, got: {err}"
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
        "11111111-1111-4111-8111-111111111111",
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

    let recovered = recover_recorded_database(dir.path(), console().as_ref())
      .expect("Step 5 retry clears corrupt leftover")
      .expect("recovery ran");
    assert_eq!(recovered, preserved);
    assert_eq!(live_title(dir.path()).await, "Recorded");
    assert_eq!(
      ledger
        .find("11111111-1111-4111-8111-111111111111")
        .expect("read")
        .expect("present")
        .stage,
      LedgerStage::Failed
    );
  }
}
