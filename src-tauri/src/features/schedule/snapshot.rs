//! Pre-replace timetable snapshots.
//!
//! Applying a preset in `replace` mode deletes every schedule entry and
//! reminder before inserting the preset's own. The `?confirm=permanent` gate
//! authorises exactly that, but a delete of the user's whole timetable should
//! still be recoverable, so a verified database snapshot is taken first:
//!
//! 1. `VACUUM INTO data/backups/rtwiki-pre-preset-<timestamp>.sqlite.partial`
//!    (the same one-statement mechanism as the slot backups, and the same
//!    `.partial`-then-rename dance: `VACUUM INTO` can leave a half-written
//!    file on failure, and the final name must never hold one).
//! 2. `PRAGMA quick_check` on the new file, through its own read-only
//!    connection. A throw or any non-`ok` row refuses and removes it.
//! 3. Only then is it renamed to the final name and the delete-and-insert
//!    transaction runs. A failure at any of the first steps refuses the
//!    replace; nothing is deleted.
//!
//! The snapshot is an ordinary bare SQLite file inside `data/backups/`, so
//! the existing `GET /api/backup/inspect?file=<name>` and
//! `POST /api/backup/restore` routes already accept it by filename, and
//! `GET /api/backup` lists it under `prePreset`. The settings panel still
//! offers only the three fixed slots (a frontend gap -- no web change here).
//!
//! At most [`PRE_PRESET_SNAPSHOT_KEEP`] are kept; older ones are removed
//! after a new one has verified.

use super::models::{ScheduleError, ScheduleResult};
use crate::core::config::{PRE_PRESET_SNAPSHOT_PREFIX, PRE_PRESET_SNAPSHOT_SUFFIX};
use crate::features::backup::{
  backups_dir_for, list_pre_preset_snapshots, pre_restore_stamp, quick_check_file,
  BACKUP_PARTIAL_SUFFIX,
};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// How many snapshots are kept. Three matches the slot backups' bound: a
/// handful of accidental replacements stays recoverable, and the folder
/// cannot grow without limit.
pub const PRE_PRESET_SNAPSHOT_KEEP: usize = 3;

/// The one user-facing message for a refused replace. No path and no SQLite
/// text: the backups directory carries the user's name (SECURITY.md §10).
pub const SNAPSHOT_FAILED_MESSAGE: &str =
  "The timetable was not replaced because its recovery snapshot could not be created or verified.";

/// `rtwiki-pre-preset-<timestamp>.sqlite`, with the same filesystem-safe
/// timestamp the restore's preserved copy uses (no `:` or `.`).
fn snapshot_filename(at: chrono::DateTime<chrono::Utc>) -> String {
  format!(
    "{PRE_PRESET_SNAPSHOT_PREFIX}{}{PRE_PRESET_SNAPSHOT_SUFFIX}",
    pre_restore_stamp(at)
  )
}

/// The target path, disambiguated if the same millisecond was already used
/// (a clock that went backwards, or two snapshots in one millisecond).
fn unique_snapshot_path(dir: &Path, filename: &str) -> PathBuf {
  let candidate = dir.join(filename);
  if !candidate.exists() {
    return candidate;
  }
  let stem = filename
    .strip_suffix(PRE_PRESET_SNAPSHOT_SUFFIX)
    .unwrap_or(filename);
  (2..)
    .map(|n| dir.join(format!("{stem}-{n}{PRE_PRESET_SNAPSHOT_SUFFIX}")))
    .find(|path| !path.exists())
    .expect("an unused snapshot name always exists")
}

/// The in-progress sibling of a snapshot (`...sqlite.partial`). It is never a
/// listed recovery point: [`list_pre_preset_snapshots`] accepts only names
/// ending in the final suffix.
fn partial_snapshot_path(target: &Path) -> PathBuf {
  let mut name = target.as_os_str().to_os_string();
  name.push(BACKUP_PARTIAL_SUFFIX);
  PathBuf::from(name)
}

/// Deletes all but the newest `keep` snapshots. Returns how many were
/// removed. Best effort: a file that cannot be deleted now (still held open)
/// is retried on the next rotation.
pub fn prune_pre_preset_snapshots(data_dir: &Path, keep: usize) -> usize {
  let mut removed = 0;
  for file in list_pre_preset_snapshots(data_dir).into_iter().skip(keep) {
    if std::fs::remove_file(file.path).is_ok() {
      removed += 1;
    }
  }
  removed
}

/// Captures and verifies a snapshot of the database before a destructive
/// preset replace. Runs on the caller's connection (the DB worker), so no
/// other database work can interleave between the snapshot and the replace
/// that follows it.
///
/// Refuses -- without leaving a file that would be trusted -- when the
/// directory cannot be created, `VACUUM INTO` fails, or `quick_check` does
/// not report exactly `ok`. The write goes to a `.partial` sibling and the
/// final name appears only after it verifies, so a failed or interrupted
/// `VACUUM INTO` can never be listed as a recovery point. The caller must
/// not delete anything after an error.
pub fn create_pre_preset_snapshot(
  conn: &Connection,
  data_dir: &Path,
  at: chrono::DateTime<chrono::Utc>,
) -> ScheduleResult<PathBuf> {
  // The refusal the user sees is always [`SNAPSHOT_FAILED_MESSAGE`] (the
  // route maps it); the payload here is the underlying io/SQLite detail for
  // the log only, so a failed replace can be diagnosed.
  let refuse_with = |detail: String| ScheduleError::Snapshot(detail);
  if data_dir.as_os_str().is_empty() {
    return Err(refuse_with("no data directory is configured".to_string()));
  }
  let dir = backups_dir_for(data_dir);
  // Every failure below is the same refusal to the user: the replace is not
  // safe without a verified snapshot. The detail stays in the log, never in
  // the response.
  std::fs::create_dir_all(&dir)
    .map_err(|err| refuse_with(format!("could not create the backups directory: {err}")))?;
  let target = unique_snapshot_path(&dir, &snapshot_filename(at));
  let partial = partial_snapshot_path(&target);

  if let Err(err) = conn.execute(
    "VACUUM INTO ?1",
    params![partial.to_string_lossy().to_string()],
  ) {
    // SQLite documents that a failed VACUUM INTO output "might be incomplete
    // and corrupt": it must never survive, neither as the partial nor under
    // the final name.
    let _ = std::fs::remove_file(&partial);
    return Err(refuse_with(format!("VACUUM INTO failed: {err}")));
  }

  // Verified before it may count as a recovery point: a truncated or
  // corrupt output is worse than none, because the replace would trust it.
  match quick_check_file(&partial) {
    Ok(true) => {}
    Ok(false) => {
      let _ = std::fs::remove_file(&partial);
      return Err(refuse_with(
        "quick_check did not report the snapshot as ok".to_string(),
      ));
    }
    Err(err) => {
      let _ = std::fs::remove_file(&partial);
      return Err(refuse_with(format!("quick_check failed: {err}")));
    }
  }

  if let Err(err) = std::fs::rename(&partial, &target) {
    let _ = std::fs::remove_file(&partial);
    return Err(refuse_with(format!(
      "could not move the verified snapshot into place: {err}"
    )));
  }

  prune_pre_preset_snapshots(data_dir, PRE_PRESET_SNAPSHOT_KEEP);
  Ok(target)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "rtwiki-schedule-snapshot-{label}-{}",
      uuid::Uuid::new_v4()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
  }

  fn source_with_one_entry() -> Connection {
    let conn = Connection::open_in_memory().expect("memory db");
    conn
      .execute_batch(
        "CREATE TABLE schedule_entries (id TEXT PRIMARY KEY, title TEXT NOT NULL);
         INSERT INTO schedule_entries (id, title) VALUES ('e1', 'Mathematics');",
      )
      .expect("fixture");
    conn
  }

  fn at(offset_seconds: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339("2026-12-18T10:00:00.000Z")
      .expect("timestamp")
      .with_timezone(&chrono::Utc)
      + chrono::Duration::seconds(offset_seconds)
  }

  #[test]
  fn a_snapshot_is_a_verified_copy_of_the_timetable() {
    let data_dir = temp_dir("verified");
    let conn = source_with_one_entry();

    let path = create_pre_preset_snapshot(&conn, &data_dir, at(0)).expect("snapshot");
    assert!(path.exists());
    assert_eq!(
      path.file_name().and_then(|name| name.to_str()),
      Some("rtwiki-pre-preset-2026-12-18T10-00-00-000Z.sqlite")
    );
    let listed: Vec<PathBuf> = list_pre_preset_snapshots(&data_dir)
      .into_iter()
      .map(|file| file.path)
      .collect();
    assert_eq!(listed, vec![path.clone()]);

    let snapshot = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
      .expect("snapshot opens");
    let title: String = snapshot
      .query_row(
        "SELECT title FROM schedule_entries WHERE id = 'e1'",
        [],
        |row| row.get(0),
      )
      .expect("row copied");
    assert_eq!(title, "Mathematics");
    assert_eq!(quick_check_file(&path), Ok(true));
    assert!(
      std::fs::read_dir(backups_dir_for(&data_dir))
        .expect("backups dir")
        .filter_map(|entry| entry.ok())
        .all(|entry| !entry
          .file_name()
          .to_string_lossy()
          .ends_with(BACKUP_PARTIAL_SUFFIX)),
      "the verified snapshot was renamed; no partial remains"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
  }

  #[test]
  fn a_failed_vacuum_leaves_no_partial_or_listed_snapshot() {
    let data_dir = temp_dir("vacuum-failed");
    let conn = source_with_one_entry();
    let dir = backups_dir_for(&data_dir);
    std::fs::create_dir_all(&dir).expect("backups dir");
    let target = unique_snapshot_path(&dir, &snapshot_filename(at(0)));
    let partial = partial_snapshot_path(&target);
    // A leftover half-written file from an earlier failed attempt.
    std::fs::write(&partial, b"half-written").expect("stale partial");
    assert!(
      list_pre_preset_snapshots(&data_dir).is_empty(),
      "a .partial is never a listed recovery point"
    );

    // VACUUM INTO cannot run inside a transaction: a deterministic failure.
    conn.execute_batch("BEGIN").expect("transaction");
    let error = create_pre_preset_snapshot(&conn, &data_dir, at(0))
      .expect_err("must refuse when the vacuum fails");
    assert!(
      matches!(error, ScheduleError::Snapshot(_)),
      "a clear refusal: {error:?}"
    );
    assert!(!partial.exists(), "the half-written partial is removed");
    assert!(!target.exists(), "no unverified final-named file");
    assert!(list_pre_preset_snapshots(&data_dir).is_empty());
    assert_eq!(
      std::fs::read_dir(&dir).expect("backups dir").count(),
      0,
      "nothing at all is left in the backups directory"
    );

    let _ = std::fs::remove_dir_all(&data_dir);
  }

  #[test]
  fn rotation_keeps_only_the_newest_three() {
    let data_dir = temp_dir("rotation");
    let conn = source_with_one_entry();
    let mut written = Vec::new();
    for second in 0..4 {
      written.push(create_pre_preset_snapshot(&conn, &data_dir, at(second)).expect("snapshot"));
    }

    let kept: Vec<PathBuf> = list_pre_preset_snapshots(&data_dir)
      .into_iter()
      .map(|file| file.path)
      .collect();
    assert_eq!(kept.len(), PRE_PRESET_SNAPSHOT_KEEP);
    assert_eq!(
      kept,
      vec![written[3].clone(), written[2].clone(), written[1].clone()],
      "newest first; the oldest was removed"
    );
    assert!(!written[0].exists());

    let _ = std::fs::remove_dir_all(&data_dir);
  }

  #[test]
  fn a_snapshot_that_cannot_be_written_refuses() {
    let data_dir = temp_dir("refused");
    let conn = source_with_one_entry();
    // A file where the backups directory belongs: `create_dir_all` fails.
    std::fs::write(backups_dir_for(&data_dir), b"not a directory").expect("blocker");
    let error = create_pre_preset_snapshot(&conn, &data_dir, at(0))
      .expect_err("must refuse when it cannot write the snapshot");
    assert!(
      matches!(error, ScheduleError::Snapshot(_)),
      "a clear refusal: {error:?}"
    );
    assert!(list_pre_preset_snapshots(&data_dir).is_empty());

    // No data directory is a refusal too, never a silent skip.
    assert!(matches!(
      create_pre_preset_snapshot(&conn, Path::new(""), at(0)),
      Err(ScheduleError::Snapshot(_))
    ));

    let _ = std::fs::remove_dir_all(&data_dir);
  }
}
