//! Startup and clean-exit markers (Phase 8 Round B) — the headless port of
//! the marker half of `src/server/bootstrap.ts:168-194, 364-373, 635-639`.
//!
//! The `clean-exit` marker lives in `data/` beside the database. It is
//! written only after every startup check has passed, and removed on a
//! clean exit. Its presence at the next start therefore means the previous
//! run did not close cleanly -- but it is only read *after* the
//! running-copy check, so a second copy never mistakes the first copy's
//! marker for a crash.
//!
//! The marker is a diagnostic, not a data file: a marker that cannot be
//! written or removed never fails startup or shutdown.
//!
//! # What a crash leaves behind
//!
//! - The marker itself: reported once and cleared at the next start.
//! - A `-wal`/`-shm` pair: SQLite recovers committed frames on the next
//!   open; nothing here deletes them.
//! - A backup `.partial`: swept by
//!   [`crate::features::backup::sweep_partial_backups`] at startup.
//! - Pre-restore files (`rtwiki.pre-restore-*`), a staged restore candidate
//!   (`rtwiki.restore-candidate`) and a restore partial
//!   (`rtwiki.restore-partial`): **deliberately kept**. They are the previous
//!   wiki a failed or interrupted restore preserved for manual recovery.
//!   Startup refuses to create (and migrate) an empty database when the live
//!   one is missing and one of these exists, and reports them otherwise
//!   ([`crate::features::backup::assess_restore_leftovers`]).
//! - A restore control ledger (`restore-control.sqlite`, ADR-061): the
//!   durable operation record (stage, execution phase, candidate and
//!   pre-restore filenames, generations, worker state, quarantine manifest).
//!   It is **not user content** and not a backup: backups are database
//!   snapshots only, so a file in `data/` is never included. Terminal
//!   operations stay as history under a bounded retention; an unresolved one
//!   is kept and startup reconciles it with the files above - refusing when
//!   the two disagree.
//!
//! Guard: an empty data directory (the default test instance) is never
//! written to. Bun's `joinPaths('', 'clean-exit')` would resolve relative to
//! the current working directory; this port refuses instead, which is the
//! same rule `createBackup` applies to an empty data directory.

use crate::core::config::CLEAN_EXIT_MARKER_FILENAME;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// `data/clean-exit` (`cleanExitMarkerPath`, `bootstrap.ts:169-171`).
/// `None` for the empty data directory, which must never write anywhere.
pub fn clean_exit_marker_path(data_dir: &Path) -> Option<PathBuf> {
  if data_dir.as_os_str().is_empty() {
    return None;
  }
  Some(data_dir.join(CLEAN_EXIT_MARKER_FILENAME))
}

/// True when a previous run left the marker behind
/// (`previousRunWasUnclean`, `bootstrap.ts:174-176`).
pub fn previous_run_was_unclean(data_dir: &Path) -> bool {
  clean_exit_marker_path(data_dir).is_some_and(|path| path.exists())
}

/// Creates the marker with the epoch-millisecond stamp Bun writes
/// (`createCleanExitMarker`, `bootstrap.ts:179-185`). Best effort: returns
/// whether it was written, and never fails startup.
pub fn create_clean_exit_marker(data_dir: &Path) -> bool {
  let Some(path) = clean_exit_marker_path(data_dir) else {
    return false;
  };
  let millis = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|elapsed| elapsed.as_millis())
    .unwrap_or(0);
  std::fs::write(path, millis.to_string()).is_ok()
}

/// Removes the marker (`clearCleanExitMarker`, `bootstrap.ts:188-194`).
/// Best effort and idempotent: returns whether it was removed.
pub fn clear_clean_exit_marker(data_dir: &Path) -> bool {
  let Some(path) = clean_exit_marker_path(data_dir) else {
    return false;
  };
  match std::fs::remove_file(path) {
    Ok(()) => true,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
    Err(_) => false,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rtwiki-marker-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).expect("temp dir");
    path
  }

  #[test]
  fn marker_is_created_and_cleared_beside_the_database() {
    let dir = temp_dir("roundtrip");
    assert!(!previous_run_was_unclean(&dir));
    assert!(create_clean_exit_marker(&dir));
    assert!(previous_run_was_unclean(&dir));
    let content = std::fs::read_to_string(dir.join(CLEAN_EXIT_MARKER_FILENAME)).expect("content");
    assert!(content.parse::<u128>().expect("epoch millis") > 0);
    assert!(clear_clean_exit_marker(&dir));
    assert!(!previous_run_was_unclean(&dir));
    // Clearing again is a harmless no-op.
    assert!(!clear_clean_exit_marker(&dir));
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn empty_data_dir_never_writes_anything() {
    // Bun's joinPaths('', …) would land in the cwd; this port refuses.
    assert_eq!(clean_exit_marker_path(Path::new("")), None);
    assert!(!previous_run_was_unclean(Path::new("")));
    assert!(!create_clean_exit_marker(Path::new("")));
    assert!(!clear_clean_exit_marker(Path::new("")));
  }
}
