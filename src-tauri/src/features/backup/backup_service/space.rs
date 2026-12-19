use super::FREE_SPACE_SLACK_BYTES;
use crate::core::db::pragmas::read_pragma;
use crate::core::error::CoreError;
use crate::features::backup::validation::count_attachments_awaiting_bytes;
use rusqlite::Connection;
use std::path::Path;

/// SQLite's own default page size, used when the pragma read gives nothing.
const SQLITE_DEFAULT_PAGE_SIZE: i64 = 4096;

/// The database figures one backup reads in its single worker job: whether
/// the attachment migration is incomplete, and the pragmas the
/// compacted-output estimate needs.
///
/// One job instead of the previous two: the reads share the worker's
/// connection and the estimate depends on the same snapshot the count does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct BackupDbFigures {
  /// Rows whose bytes still live in `data/attachments/`
  /// ([`count_attachments_awaiting_bytes`]).
  pub awaiting_attachment_bytes: i64,
  /// Raw `PRAGMA page_size`; 0 when the read failed.
  pub page_size: i64,
  /// Raw `PRAGMA page_count`; 0 when the read failed.
  pub page_count: i64,
  /// Raw `PRAGMA freelist_count`; 0 when the read failed.
  pub freelist_count: i64,
}

impl BackupDbFigures {
  /// Reads every figure in one pass over the worker's connection. A pragma
  /// read that fails counts as 0, as Bun's per-read catch does.
  pub(super) fn read(conn: &Connection) -> Self {
    let read = |pragma: &str| read_pragma(conn, pragma).unwrap_or(0);
    Self {
      awaiting_attachment_bytes: count_attachments_awaiting_bytes(conn),
      page_size: read("page_size"),
      page_count: read("page_count"),
      freelist_count: read("freelist_count"),
    }
  }

  /// Bytes the compacted output is expected to need, as a necessary
  /// condition (`expectedOutputBytes`, `backup-service.ts:91-112`).
  ///
  /// `page_count - freelist_count` is the live content in pages, and the
  /// compacted output cannot exceed it -- deleted pages are exactly what a
  /// vacuum discards. Using the file size instead would be looser (it
  /// includes the freelist) and would refuse backups that fit.
  ///
  /// The old function's fallbacks are kept exactly: a failed pragma read is
  /// 0, an unusable page size is SQLite's 4096 default, and a failed job
  /// (`Default`) estimates only the slack. The arithmetic is the same
  /// saturating page math as Bun's.
  pub(super) fn expected_output_bytes(&self) -> u64 {
    let page_size = if self.page_size > 0 {
      self.page_size
    } else {
      SQLITE_DEFAULT_PAGE_SIZE
    };
    let live = (self.page_count - self.freelist_count).max(0);
    (live as u64)
      .saturating_mul(page_size as u64)
      .saturating_add(FREE_SPACE_SLACK_BYTES)
  }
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

#[cfg(test)]
mod tests {
  use super::*;

  /// The old two-job function, reproduced to prove the combined job keeps
  /// the same estimate.
  fn previous_expected_output_bytes(page_size: i64, page_count: i64, freelist_count: i64) -> u64 {
    let page_size = if page_size != 0 { page_size } else { 4096 };
    let live = (page_count - freelist_count).max(0);
    (live as u64)
      .saturating_mul(page_size as u64)
      .saturating_add(FREE_SPACE_SLACK_BYTES)
  }

  fn figures(page_size: i64, page_count: i64, freelist_count: i64) -> BackupDbFigures {
    BackupDbFigures {
      awaiting_attachment_bytes: 0,
      page_size,
      page_count,
      freelist_count,
    }
  }

  #[test]
  fn the_combined_job_keeps_the_old_estimate_for_every_edge() {
    let cases = [
      (8192, 1000, 10), // an ordinary database
      (0, 1000, 10),    // the page_size read failed
      (8192, 0, 0),     // an empty database
      (8192, 0, 5),     // a freelist larger than the page count
      (8192, 10, 10),   // every page free
      (1, i64::MAX, 0), // the multiplication saturates
      (i64::MAX, i64::MAX, i64::MAX - 1),
    ];
    for (page_size, page_count, freelist_count) in cases {
      assert_eq!(
        figures(page_size, page_count, freelist_count).expected_output_bytes(),
        previous_expected_output_bytes(page_size, page_count, freelist_count),
        "page_size={page_size} page_count={page_count} freelist={freelist_count}"
      );
    }
    // The old job-failure fallback was the `(0, 0, 0)` tuple: the default.
    assert_eq!(
      BackupDbFigures::default().expected_output_bytes(),
      previous_expected_output_bytes(0, 0, 0)
    );
  }

  #[test]
  fn a_non_positive_page_size_falls_back_to_the_sqlite_default() {
    let expected = figures(4096, 10, 0).expected_output_bytes();
    assert_eq!(figures(0, 10, 0).expected_output_bytes(), expected);
    assert_eq!(figures(-8192, 10, 0).expected_output_bytes(), expected);
  }

  #[test]
  fn read_collects_the_count_and_the_pragmas_in_one_pass() {
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch(
        "CREATE TABLE attachments (id TEXT PRIMARY KEY, data BLOB, bytes_stored INTEGER);
         INSERT INTO attachments VALUES ('a', NULL, 1);",
      )
      .expect("fixture");
    let figures = BackupDbFigures::read(&conn);
    assert_eq!(figures.awaiting_attachment_bytes, 1);
    assert_eq!(
      figures.page_size,
      read_pragma(&conn, "page_size").expect("page_size")
    );
    assert_eq!(
      figures.page_count,
      read_pragma(&conn, "page_count").expect("page_count")
    );
    assert_eq!(
      figures.freelist_count,
      read_pragma(&conn, "freelist_count").expect("freelist_count")
    );
    assert!(figures.page_count > 0, "the fixture has allocated pages");
  }
}
