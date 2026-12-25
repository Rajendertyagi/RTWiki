use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::create_console_logger;
use crate::features::backup::backup_service::run_backup as run_slot_backup;
use crate::features::backup::models::{BackupOutcome, BackupSlot};
use crate::features::backup::restore_service::file_ops::{MaintenanceConnection, RestoreFileOps};

pub(super) static NATIVE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) struct TempDir(PathBuf);

impl TempDir {
  pub(super) fn new(label: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("rtwiki-native-{label}-{}", uuid::Uuid::new_v4()));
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

/// A live, migrated database with one page, and a validated backup slot of
/// it. The worker is open, exactly as the route reaches the pipeline.
pub(super) async fn fixture(label: &str) -> (TempDir, Arc<DbWorker>) {
  let dir = TempDir::new(label);
  ControlLedger::init_new(dir.path()).expect("control ledger");
  let worker = Arc::new(
    DbWorker::start(
      dir.path().join(DATABASE_FILENAME),
      dir.path().join("attachments"),
      create_console_logger(),
    )
    .await
    .expect("worker starts"),
  );
  worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
         VALUES ('page-1', 'Kept', 'body', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("seed page");
  let outcome = run_slot_backup(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    BackupSlot::Daily,
    create_console_logger(),
  )
  .await
  .expect("backup");
  // A restore in a parallel test interrupts the process-wide backup gate,
  // and `run_backup` reports that as `Ok(BackupOutcome::Err)`: the slot
  // would silently not exist. The lock prevents it; this assertion makes
  // the failure unmistakable if it ever happens again.
  assert!(
    matches!(outcome, BackupOutcome::Ok { .. }),
    "the fixture backup must be written, got {outcome:?}"
  );
  (dir, worker)
}

pub(super) fn operation_id() -> String {
  uuid::Uuid::new_v4().to_string()
}

/// A maintenance seam that refuses to open, as a locked or read-only data
/// directory would.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RefusingMaintenanceOps;

impl RestoreFileOps for RefusingMaintenanceOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    crate::features::backup::restore_service::file_ops::durable_copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
  }
  fn open_maintenance(
    &self,
    _path: &Path,
  ) -> Result<
    MaintenanceConnection,
    crate::features::backup::restore_service::file_ops::MaintenanceError,
  > {
    Err(
      crate::features::backup::restore_service::file_ops::MaintenanceError::NotVerified(
        "injected: the maintenance connection is unavailable".to_string(),
      ),
    )
  }
}

/// Removes the live database when `open_maintenance` is called, then fails
/// to open â€” simulating a missing live file during restore settlement (C3).
pub(super) struct DeletingMaintenanceOps;

impl RestoreFileOps for DeletingMaintenanceOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    crate::features::backup::restore_service::file_ops::durable_copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
  }
  fn open_maintenance(
    &self,
    path: &Path,
  ) -> Result<
    MaintenanceConnection,
    crate::features::backup::restore_service::file_ops::MaintenanceError,
  > {
    for suffix in ["", "-wal", "-shm"] {
      let p = crate::features::backup::restore_service::types::with_suffix(path, suffix);
      let _ = std::fs::remove_file(p);
    }
    Err(
      crate::features::backup::restore_service::file_ops::MaintenanceError::NotVerified(
        "injected: live database vanished before maintenance open".to_string(),
      ),
    )
  }
}

/// A file made read-only for the test's lifetime and restored on drop, so a
/// failing assertion never leaves an undeletable temp directory behind.
pub(super) struct ReadOnlyFile(PathBuf);

impl ReadOnlyFile {
  pub(super) fn set(path: &Path) -> Self {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).expect("read-only");
    Self(path.to_path_buf())
  }
}

impl Drop for ReadOnlyFile {
  // Clearing the read-only attribute is exactly the point: it is the Windows
  // file attribute this test set, and a test temp directory must stay
  // deletable afterwards.
  #[allow(clippy::permissions_set_readonly_false)]
  fn drop(&mut self) {
    let Ok(metadata) = std::fs::metadata(&self.0) else {
      return;
    };
    let mut permissions = metadata.permissions();
    permissions.set_readonly(false);
    let _ = std::fs::set_permissions(&self.0, permissions);
  }
}

/// Opens the real maintenance connection, then blocks the snapshot
/// destination and makes the live database read-only: the snapshot fails
/// while the original bytes are intact, and the worker cannot reopen.
pub(super) struct FailingSnapshotOps {
  pub(super) live: PathBuf,
  pub(super) pre_restore: PathBuf,
  pub(super) readonly: std::sync::Mutex<Option<ReadOnlyFile>>,
}

impl FailingSnapshotOps {
  pub(super) fn release(&self) {
    let _ = self.readonly.lock().expect("readonly").take();
  }
}

impl RestoreFileOps for FailingSnapshotOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    crate::features::backup::restore_service::file_ops::durable_copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
  }
  fn open_maintenance(
    &self,
    path: &Path,
  ) -> Result<
    MaintenanceConnection,
    crate::features::backup::restore_service::file_ops::MaintenanceError,
  > {
    let connection = MaintenanceConnection::open(path)?;
    // The snapshot writes a NEW file: a directory at its planned name makes
    // it fail after the maintenance connection is already open.
    std::fs::create_dir_all(&self.pre_restore).expect("the snapshot destination is blocked");
    *self.readonly.lock().expect("readonly") = Some(ReadOnlyFile::set(&self.live));
    Ok(connection)
  }
}

pub(super) fn poll_once_parked<F>(future: &mut std::pin::Pin<&mut F>, why: &str)
where
  F: std::future::Future + ?Sized,
{
  let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
  assert!(
    future.as_mut().poll(&mut cx).is_pending(),
    "{why}: expected the future to be parked"
  );
}
