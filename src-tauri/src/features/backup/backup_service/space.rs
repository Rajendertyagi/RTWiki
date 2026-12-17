use super::FREE_SPACE_SLACK_BYTES;
use crate::core::db::pragmas::read_pragma;
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use std::path::Path;

/// Bytes the compacted output is expected to need, as a necessary
/// condition (`expectedOutputBytes`, `backup-service.ts:91-112`).
///
/// `page_count - freelist_count` is the live content in pages, and the
/// compacted output cannot exceed it -- deleted pages are exactly what a
/// vacuum discards. Using the file size instead would be looser (it includes
/// the freelist) and would refuse backups that fit. A pragma read that fails
/// counts as 0, as Bun's per-read catch does.
pub(super) async fn expected_output_bytes(worker: &DbWorker) -> u64 {
  let (page_size, page_count, freelist_count) = worker
    .submit(|conn| {
      let read = |pragma: &str| read_pragma(conn, pragma).unwrap_or(0);
      Ok((
        read("page_size"),
        read("page_count"),
        read("freelist_count"),
      ))
    })
    .await
    .unwrap_or((0, 0, 0));
  let page_size = if page_size != 0 { page_size } else { 4096 };
  let live = (page_count - freelist_count).max(0);
  (live as u64)
    .saturating_mul(page_size as u64)
    .saturating_add(FREE_SPACE_SLACK_BYTES)
}

/// Free bytes available to the caller on the volume holding `dir`, or
/// `None` when it cannot be determined. `None` is not a reason to refuse:
/// the write is attempted anyway and a genuine full disk is reported with
/// its own reason. Refusing on an unreadable stat would make backups stop
/// for a reason the user cannot act on.
#[cfg(windows)]
pub(super) fn free_space_bytes(dir: &Path) -> Option<u64> {
  use std::os::windows::ffi::OsStrExt;

  #[link(name = "kernel32")]
  extern "system" {
    #[link_name = "GetDiskFreeSpaceExW"]
    fn get_disk_free_space_ex_w(
      directory_name: *const u16,
      free_bytes_available_to_caller: *mut u64,
      total_number_of_bytes: *mut u64,
      total_number_of_free_bytes: *mut u64,
    ) -> i32;
  }

  let wide: Vec<u16> = dir
    .as_os_str()
    .encode_wide()
    .chain(std::iter::once(0))
    .collect();
  let mut available: u64 = 0;
  let mut total: u64 = 0;
  let mut free: u64 = 0;
  let ok =
    unsafe { get_disk_free_space_ex_w(wide.as_ptr(), &mut available, &mut total, &mut free) };
  if ok == 0 {
    None
  } else {
    Some(available)
  }
}

/// Non-Windows: no portable free-space query here, so the precheck cannot
/// tell and proceeds -- the same outcome as Bun's `statfs` catch branch.
#[cfg(not(windows))]
pub(super) fn free_space_bytes(_dir: &Path) -> Option<u64> {
  None
}

/// The free-space precheck (`hasRoomFor`, `backup-service.ts:114-125`).
pub(super) fn has_room_for(bytes: u64, dir: &Path) -> bool {
  free_space_bytes(dir).is_none_or(|available| available >= bytes)
}

/// The SQLite message for the log, never a path
/// (`backup-service.ts:269`).
pub(super) fn error_detail(err: &CoreError) -> String {
  match err {
    CoreError::Database(sqlite) => sqlite.to_string(),
    other => other.to_string(),
  }
}

/// The `code` Bun logs with a failed backup, when there is one. Bun reads a
/// `NodeJS.ErrnoException.code`; for a SQLite failure that is the SQLite
/// code name. Only `SQLITE_FULL` is mapped here -- it is the one the reason
/// classification depends on -- and other failures log no code rather than
/// a wrong one.
pub(super) fn error_code(err: &CoreError) -> Option<&'static str> {
  match err {
    CoreError::Database(rusqlite::Error::SqliteFailure(code, _))
      if code.code == rusqlite::ErrorCode::DiskFull =>
    {
      Some("SQLITE_FULL")
    }
    _ => None,
  }
}

pub(super) fn is_disk_full(err: &CoreError) -> bool {
  matches!(
    err,
    CoreError::Database(rusqlite::Error::SqliteFailure(code, _))
      if code.code == rusqlite::ErrorCode::DiskFull
  )
}

pub(super) fn remove_if_present(path: &Path) -> std::io::Result<()> {
  match std::fs::remove_file(path) {
    Ok(()) => Ok(()),
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(err) => Err(err),
  }
}
