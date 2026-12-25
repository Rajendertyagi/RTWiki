use super::super::*;
use crate::core::db::DbWorker;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::ledger::RestoreOperationRecord;
use std::path::{Path, PathBuf};

pub(super) const OPERATION_ID: &str = "11111111-1111-4111-8111-111111111111";

pub(super) struct TempDir(PathBuf);

impl TempDir {
  pub(super) fn new(label: &str) -> Self {
    let dir =
      std::env::temp_dir().join(format!("rtwiki-recovery-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Self(dir)
  }
  pub(super) fn path(&self) -> &Path {
    &self.0
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

pub(super) fn console() -> crate::core::logging::SharedLogger {
  create_console_logger()
}

pub(super) async fn make_database(dir: &Path, title: &str) -> DbWorker {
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
pub(super) async fn make_preserved(dir: &Path, title: &str, generation: &str, preserved: &Path) {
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

pub(super) fn unresolved_record(
  preserved: &Path,
  original: &str,
  restored: &str,
) -> RestoreOperationRecord {
  let mut record = RestoreOperationRecord::accepted(
    OPERATION_ID.to_string(),
    original.to_string(),
    restored.to_string(),
    Some("rtwiki-backup-daily".to_string()),
    None,
    "2026-01-01T00:00:00.000Z",
  );
  let (size, sha256) =
    super::super::super::file_ops::file_size_and_sha256(preserved).expect("preserved identity");
  record.stage = LedgerStage::NeedsRecovery;
  // The preserved identity is recorded after the preserving step; the
  // ledger contract refuses it at an earlier phase.
  record.phase = crate::features::backup::restore_service::ledger::ExecutionPhase::Preserving;
  record.preserved_filename = preserved
    .file_name()
    .map(|name| name.to_string_lossy().into_owned());
  record.preserved_sha256 = Some(sha256);
  record.preserved_size = Some(size);
  record
}

pub(super) async fn live_title(dir: &Path) -> String {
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
