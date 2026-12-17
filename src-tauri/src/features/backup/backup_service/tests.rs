use super::space::{free_space_bytes, has_room_for};
use crate::core::config::BACKUPS_DIR;
use crate::features::backup::models::{BackupSlot, BACKUP_PARTIAL_SUFFIX};
use std::path::{Path, PathBuf};

use super::*;

#[test]
fn slot_paths_use_the_fixed_names_and_partial_suffix() {
  let dir = Path::new("C:/app/data");
  assert_eq!(
    backups_dir_for(dir),
    PathBuf::from("C:/app/data").join(BACKUPS_DIR)
  );
  assert_eq!(slot_filename(BackupSlot::Daily), "rtwiki-backup-daily");
  assert_eq!(
    slot_path(dir, BackupSlot::Weekly),
    backups_dir_for(dir).join("rtwiki-backup-weekly")
  );
  let partial = partial_path_for(dir, BackupSlot::Monthly);
  assert!(partial.to_string_lossy().ends_with(BACKUP_PARTIAL_SUFFIX));
  assert_eq!(
    partial,
    backups_dir_for(dir).join("rtwiki-backup-monthly.partial")
  );
}

#[test]
fn room_check_proceeds_when_free_space_is_unknown_or_sufficient() {
  // Zero bytes always fit; an impossible request is refused only where
  // free space can actually be read.
  assert!(has_room_for(0, Path::new("C:/")));
  if free_space_bytes(Path::new("C:/")).is_some() {
    assert!(!has_room_for(u64::MAX, Path::new("C:/")));
  }
}

/// On Windows a concurrent validation holds the slot open without delete
/// sharing, so the rename is retried briefly instead of failing the backup.
#[cfg(windows)]
#[tokio::test]
async fn the_slot_rename_is_retried_while_the_target_is_held_open() {
  use super::create::rename_with_retry;
  use std::os::windows::fs::OpenOptionsExt;
  use std::time::Duration;

  let dir = std::env::temp_dir().join(format!("rtwiki-rename-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let from = dir.join("partial");
  let to = dir.join("slot");
  std::fs::write(&from, b"new").expect("partial");
  std::fs::write(&to, b"old").expect("slot");

  // No sharing at all: the rename fails until the handle is released.
  let held = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&to)
    .expect("hold the slot");
  let release = tokio::spawn(async move {
    tokio::time::sleep(Duration::from_millis(150)).await;
    drop(held);
  });
  rename_with_retry(&from, &to, 5, Duration::from_millis(100))
    .await
    .expect("the retry outlives the hold");
  release.await.expect("release task");
  assert_eq!(std::fs::read(&to).expect("slot"), b"new");
  assert!(!from.exists());
  let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[tokio::test]
async fn the_slot_rename_reports_failure_when_the_hold_outlasts_the_retries() {
  use super::create::rename_with_retry;
  use std::os::windows::fs::OpenOptionsExt;
  use std::time::Duration;

  let dir = std::env::temp_dir().join(format!("rtwiki-rename-fail-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&dir).expect("dir");
  let from = dir.join("partial");
  let to = dir.join("slot");
  std::fs::write(&from, b"new").expect("partial");
  std::fs::write(&to, b"old").expect("slot");
  let held = std::fs::OpenOptions::new()
    .read(true)
    .share_mode(0)
    .open(&to)
    .expect("hold the slot");
  let error = rename_with_retry(&from, &to, 2, Duration::from_millis(10))
    .await
    .expect_err("the hold outlasts the retries");
  assert!(
    error.raw_os_error().is_some(),
    "a real sharing error: {error}"
  );
  drop(held);
  // The previous slot survives untouched.
  assert_eq!(std::fs::read(&to).expect("slot"), b"old");
  let _ = std::fs::remove_dir_all(&dir);
}
