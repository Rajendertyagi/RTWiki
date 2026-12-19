use super::*;
use crate::core::logging::create_console_logger;
use crate::features::backup::models::{BackupValidationReason, InspectOutcome, ValidationOutcome};
use serde_json::json;
use std::path::{Path, PathBuf};

fn temp_dir(label: &str) -> PathBuf {
  let path = std::env::temp_dir().join(format!("rtwiki-backup-{label}-{}", uuid::Uuid::new_v4()));
  std::fs::create_dir_all(&path).expect("temp dir");
  path
}

#[test]
fn candidate_resolution_accepts_only_a_bare_filename() {
  let dir = temp_dir("resolve");
  assert_eq!(
    resolve_backup_candidate(&dir, "rtwiki-backup-daily"),
    Ok(dir.join("backups").join("rtwiki-backup-daily"))
  );
  // `rtwiki.sqlite` is a legal bare filename -- and resolves inside
  // backups/, never to the live database.
  assert_eq!(
    resolve_backup_candidate(&dir, "rtwiki.sqlite"),
    Ok(dir.join("backups").join("rtwiki.sqlite"))
  );
  for attempt in [
    "../rtwiki.sqlite",
    "../../server.json",
    "..\\..\\server.json",
    "/etc/passwd",
    "C:/Windows/win.ini",
    "sub/dir/file.sqlite",
    "",
    ".",
    "..",
    "..foo",
    "rtwiki.sqlite:stream",
    "rtwiki-backup-daily:evil.exe",
  ] {
    assert_eq!(
      resolve_backup_candidate(&dir, attempt),
      Err(attempt.to_string()),
      "{attempt} must be refused"
    );
  }
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_refuses_an_ntfs_alternate_data_stream_name() {
  let dir = temp_dir("ads");
  let logger = create_console_logger();
  // `name:stream` reaches bytes attached to another file on NTFS; it is
  // refused exactly like any other non-bare name, before a file is read.
  for attempt in ["rtwiki.sqlite:stream", "rtwiki-backup-daily:evil.exe"] {
    assert_eq!(
      inspect_backup(&dir, attempt, logger.as_ref()),
      InspectOutcome::PathOutsideBackups(attempt.to_string()),
      "{attempt} must be refused"
    );
  }
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_refuses_an_outside_name_without_touching_anything() {
  let dir = temp_dir("inspect");
  let logger = create_console_logger();
  assert_eq!(
    inspect_backup(&dir, "../x", logger.as_ref()),
    InspectOutcome::PathOutsideBackups("../x".to_string())
  );
  assert_eq!(
    inspect_backup(&dir, "rtwiki-backup-daily", logger.as_ref()),
    InspectOutcome::Validation(ValidationOutcome::Err(BackupValidationReason::NotAFile))
  );
  assert_eq!(
    inspect_backup(Path::new(""), "x", logger.as_ref()),
    InspectOutcome::Unavailable
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stamp_is_a_windows_safe_iso_string() {
  let at = chrono::DateTime::parse_from_rfc3339("2026-12-16T12:34:56.789Z")
    .expect("timestamp")
    .with_timezone(&chrono::Utc);
  assert_eq!(pre_restore_stamp(at), "2026-12-16T12-34-56-789Z");
  assert_eq!(
    pre_restore_path(Path::new("C:/app/data"), at),
    PathBuf::from("C:/app/data/rtwiki.pre-restore-2026-12-16T12-34-56-789Zrtwiki.sqlite")
  );
}

#[test]
fn failure_json_matches_the_route_contract() {
  assert_eq!(
    RestoreFailure::Unavailable.to_json(),
    json!({"kind": "unavailable"})
  );
  assert_eq!(
    RestoreFailure::PathOutsideBackups("../x".to_string()).to_json(),
    json!({"kind": "path-outside-backups", "filename": "../x"})
  );
  assert_eq!(
    RestoreFailure::Invalid(ValidationOutcome::Err(BackupValidationReason::Corrupt)).to_json(),
    json!({"kind": "invalid", "outcome": {"ok": false, "reason": "corrupt"}})
  );
  assert_eq!(
    RestoreFailure::SwapFailed {
      detail: "ENOSPC".to_string(),
      reopen_error: None
    }
    .to_json(),
    json!({"kind": "swap-failed", "detail": "ENOSPC"})
  );
  let with_reopen = RestoreFailure::SwapFailed {
    detail: "ENOSPC".to_string(),
    reopen_error: Some("malformed".to_string()),
  }
  .to_json();
  assert_eq!(
    with_reopen,
    json!({"kind": "swap-failed", "detail": "ENOSPC", "reopenError": "malformed"})
  );
  let keys: Vec<&str> = with_reopen
    .as_object()
    .expect("object")
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(keys, ["kind", "detail", "reopenError"]);
}

#[test]
fn a_failed_durable_copy_leaves_the_live_database_untouched() {
  let dir = temp_dir("durable-fail");
  let source = dir.join("source");
  std::fs::write(&source, vec![7u8; 4096]).expect("source");
  let live = dir.join("rtwiki.sqlite");
  std::fs::write(&live, b"previous database").expect("live");
  // A directory where the partial file belongs makes the copy fail.
  std::fs::create_dir(dir.join(RESTORE_PARTIAL_FILENAME)).expect("block partial");

  durable_copy(&source, &live).expect_err("the copy must fail");

  // The live path still holds the previous database: that is the point of
  // copying through the partial name.
  assert_eq!(std::fs::read(&live).expect("live"), b"previous database");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_durable_copy_replaces_the_live_database_and_leaves_no_partial() {
  let dir = temp_dir("durable-ok");
  let source = dir.join("source");
  std::fs::write(&source, b"new database").expect("source");
  let live = dir.join("rtwiki.sqlite");
  std::fs::write(&live, b"old database").expect("live");

  let copied = durable_copy(&source, &live).expect("copy");

  assert_eq!(copied, 12);
  assert_eq!(std::fs::read(&live).expect("live"), b"new database");
  assert!(!dir.join(RESTORE_PARTIAL_FILENAME).exists());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restore_leftovers_are_only_fatal_when_the_live_database_is_gone() {
  let dir = temp_dir("leftovers");
  assert_eq!(assess_restore_leftovers(&dir), None);

  // A completed restore keeps its previous database while the live one exists.
  std::fs::write(
    dir.join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
    b"old",
  )
  .expect("pre-restore");
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Interrupted { .. })
  ));

  std::fs::write(dir.join("rtwiki.sqlite"), b"live").expect("live");
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Completed { .. })
  ));

  // No live database and a partial copy: an interrupted restore, and the
  // message says refusing is deliberate.
  std::fs::remove_file(dir.join("rtwiki.sqlite")).expect("remove live");
  std::fs::write(dir.join(RESTORE_PARTIAL_FILENAME), b"partial").expect("partial");
  let leftover = assess_restore_leftovers(&dir).expect("detected");
  assert!(matches!(leftover, RestoreLeftover::Interrupted { .. }));
  assert!(interrupted_restore_message(&leftover).contains("will not start on an empty database"));
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_restore_gate_serialises_and_reports_activity() {
  let gate = RestoreGate::new();
  let held = gate.acquire().await;
  assert!(gate.is_restore_in_progress());
  assert!(
    !gate.wait_idle(std::time::Duration::from_millis(20)).await,
    "a held gate is not idle"
  );
  drop(held);
  assert!(!gate.is_restore_in_progress());
  assert!(gate.wait_idle(std::time::Duration::from_millis(50)).await);
}
