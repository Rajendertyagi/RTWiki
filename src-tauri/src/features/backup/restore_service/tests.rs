use super::*;
use crate::core::logging::create_console_logger;
use crate::features::backup::models::{BackupValidationReason, InspectOutcome, ValidationOutcome};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn sha256_hex(bytes: &[u8]) -> String {
  use std::fmt::Write as _;
  let digest = Sha256::digest(bytes);
  let mut text = String::with_capacity(digest.len() * 2);
  for byte in digest {
    let _ = write!(text, "{byte:02x}");
  }
  text
}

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
fn lease_refusals_use_the_existing_swap_failed_contract() {
  assert_eq!(
    RestoreFailure::backup_gate_timeout().to_json(),
    json!({"kind": "swap-failed", "detail": BACKUP_GATE_TIMEOUT_DETAIL})
  );
  assert_eq!(
    RestoreFailure::vacuum_wait_timeout().to_json(),
    json!({"kind": "swap-failed", "detail": VACUUM_WAIT_TIMEOUT_DETAIL})
  );
}

#[test]
fn staging_records_the_size_and_digest_of_the_copied_bytes_and_cleans_up() {
  let dir = temp_dir("staging");
  let backups = dir.join("backups");
  std::fs::create_dir_all(&backups).expect("backups");
  let source = backups.join("rtwiki-backup-daily");
  let bytes = b"SQLite format 3\0 staging does not validate".to_vec();
  std::fs::write(&source, &bytes).expect("source");

  let staged = stage_backup(&dir, &source).expect("staged");
  assert_eq!(staged.byte_size(), bytes.len() as u64);
  assert_eq!(staged.sha256(), sha256_hex(&bytes));
  let staged_path = staged.path().to_path_buf();
  assert_eq!(
    std::fs::read(&staged_path).expect("staged bytes"),
    bytes,
    "the staged artifact is exactly the slot's bytes"
  );
  drop(staged);
  assert!(!staged_path.exists(), "the staging file is removed on drop");
  assert_eq!(
    std::fs::read(&source).expect("slot"),
    bytes,
    "the slot is never consumed"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staging_replaces_a_stale_plain_staging_file() {
  let dir = temp_dir("staging-stale");
  let backups = dir.join("backups");
  std::fs::create_dir_all(&backups).expect("backups");
  let source = backups.join("rtwiki-backup-daily");
  let bytes = b"fresh candidate".to_vec();
  std::fs::write(&source, &bytes).expect("source");
  std::fs::write(dir.join(RESTORE_STAGING_FILENAME), b"stale").expect("stale staging");

  let staged = stage_backup(&dir, &source).expect("staged over the stale file");
  assert_eq!(std::fs::read(staged.path()).expect("staged"), bytes);
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staging_refuses_a_missing_backup() {
  let dir = temp_dir("staging-missing");
  std::fs::create_dir_all(dir.join("backups")).expect("backups");
  assert_eq!(
    stage_backup(&dir, &dir.join("backups").join("rtwiki-backup-daily")).err(),
    Some(StageFailure::Missing)
  );
  assert!(!dir.join(RESTORE_STAGING_FILENAME).exists());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staging_refuses_a_source_outside_the_backups_directory() {
  let dir = temp_dir("staging-outside");
  std::fs::create_dir_all(dir.join("backups")).expect("backups");
  let live = dir.join("rtwiki.sqlite");
  std::fs::write(&live, b"live").expect("live");
  assert_eq!(
    stage_backup(&dir, &live).err(),
    Some(StageFailure::PathOutside)
  );
  assert!(!dir.join(RESTORE_STAGING_FILENAME).exists());
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staging_refuses_a_directory_at_the_staging_name() {
  let dir = temp_dir("staging-dir");
  let backups = dir.join("backups");
  std::fs::create_dir_all(&backups).expect("backups");
  let source = backups.join("rtwiki-backup-daily");
  std::fs::write(&source, b"candidate").expect("source");
  std::fs::create_dir(dir.join(RESTORE_STAGING_FILENAME)).expect("blocking directory");

  match stage_backup(&dir, &source) {
    Err(StageFailure::Io(detail)) => assert!(detail.contains("directory"), "{detail}"),
    other => panic!("expected a staging I/O refusal: {other:?}"),
  }
  assert_eq!(std::fs::read(&source).expect("slot"), b"candidate");
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_staged_candidate_is_fatal_only_when_the_live_database_is_gone() {
  let dir = temp_dir("leftovers-staged");
  std::fs::write(dir.join(RESTORE_STAGING_FILENAME), b"staged").expect("staged");
  let leftover = assess_restore_leftovers(&dir).expect("detected");
  assert!(matches!(leftover, RestoreLeftover::Interrupted { .. }));
  assert_eq!(
    leftover.staged(),
    Some(dir.join(RESTORE_STAGING_FILENAME).as_path())
  );
  assert!(interrupted_restore_message(&leftover).contains(RESTORE_STAGING_FILENAME));

  // A live database downgrades the same leftover to a report.
  std::fs::write(dir.join("rtwiki.sqlite"), b"live").expect("live");
  let leftover = assess_restore_leftovers(&dir).expect("detected");
  assert!(matches!(leftover, RestoreLeftover::Completed { .. }));
  assert!(leftover.staged().is_some());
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
async fn the_restore_gate_admits_one_restore_and_reports_activity() {
  let gate = RestoreGate::new();
  assert_eq!(gate.admission(), RestoreAdmission::Running);
  let held = gate.acquire().await.expect("first restore is admitted");
  assert!(gate.is_restore_in_progress());
  // A second restore waits behind the first while admission is open.
  let mut second = Box::pin(gate.acquire());
  assert!(
    tokio::time::timeout(std::time::Duration::from_millis(20), &mut second)
      .await
      .is_err(),
    "one restore runs at a time"
  );
  drop(held);
  let second = tokio::time::timeout(std::time::Duration::from_millis(50), second)
    .await
    .expect("the queued restore runs after the first")
    .expect("admitted");
  drop(second);
  assert!(!gate.is_restore_in_progress());
}

/// Waits (bounded, by yielding, never sleeping) for the gate to reach a phase.
async fn wait_for_admission(gate: &RestoreGate, expected: RestoreAdmission) {
  tokio::time::timeout(std::time::Duration::from_secs(5), async {
    while gate.admission() != expected {
      tokio::task::yield_now().await;
    }
  })
  .await
  .expect("the gate never reached the expected admission phase");
}

/// P1.2: once shutdown closes admission, a new restore is **refused at once**
/// - even while the admitted restore still runs - instead of being queued to
/// start after the shutdown's idle check.
#[tokio::test]
async fn a_quiescing_gate_refuses_a_new_restore_instead_of_queueing_it() {
  let gate = RestoreGate::new();
  let held = gate.acquire().await.expect("first restore is admitted");

  let begin = gate.begin_shutdown(std::time::Duration::from_secs(5));
  let drive = async {
    wait_for_admission(&gate, RestoreAdmission::Quiescing).await;
    let refused = tokio::time::timeout(std::time::Duration::from_millis(50), gate.acquire())
      .await
      .expect("the refusal is immediate, not queued behind the held permit")
      .expect_err("a quiescing gate refuses new restores");
    assert_eq!(refused.admission, RestoreAdmission::Quiescing);
    // The admitted restore keeps its permit; releasing it completes the
    // barrier.
    drop(held);
  };
  let (barrier, ()) = tokio::join!(begin, drive);
  let mut barrier = barrier.expect("the barrier follows the released permit");
  assert_eq!(gate.admission(), RestoreAdmission::Quiescing);
  barrier.commit();
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
}

/// P1.2: a restore admitted before quiescing is waited for, and its permit is
/// not taken away by the barrier.
#[tokio::test]
async fn a_restore_admitted_before_quiescing_is_waited_for() {
  let gate = RestoreGate::new();
  let held = gate.acquire().await.expect("restore admitted");

  let begin = gate.begin_shutdown(std::time::Duration::from_secs(5));
  let drive = async {
    wait_for_admission(&gate, RestoreAdmission::Quiescing).await;
    assert!(
      gate.is_restore_in_progress(),
      "the barrier cannot take the admitted restore's permit"
    );
    drop(held);
  };
  let (barrier, ()) = tokio::join!(begin, drive);
  let barrier = barrier.expect("the barrier completes once the restore settles");
  assert_eq!(
    gate.admission(),
    RestoreAdmission::Quiescing,
    "an uncommitted barrier keeps admission closed while it is held"
  );
  drop(barrier);
  assert_eq!(
    gate.admission(),
    RestoreAdmission::Running,
    "dropping an uncommitted barrier reopens admission"
  );
}

/// P1.2 deferred-timeout policy: only a shutdown that truly gives up reopens
/// admission; a barrier that committed is terminal forever.
#[tokio::test]
async fn a_deferred_barrier_reopens_admission_but_a_committed_one_never_does() {
  let gate = RestoreGate::new();
  let held = gate.acquire().await.expect("restore admitted");

  let deferred = gate
    .begin_shutdown(std::time::Duration::from_millis(20))
    .await;
  assert!(deferred.is_err(), "the restore outlasts the wait");
  assert_eq!(
    gate.admission(),
    RestoreAdmission::Running,
    "a deferred shutdown reopens admission"
  );
  assert!(
    gate.is_restore_in_progress(),
    "the active restore keeps its permit"
  );

  drop(held);
  let mut barrier = gate
    .begin_shutdown(std::time::Duration::from_secs(1))
    .await
    .expect("idle now");
  barrier.commit();
  drop(barrier);
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);

  let refused = gate.acquire().await.expect_err("stopped is terminal");
  assert_eq!(refused.admission, RestoreAdmission::Stopped);
  // A later shutdown attempt still proceeds (it never reopens), so shutdown
  // stays idempotent without an admission gate of its own.
  let terminal = gate
    .begin_shutdown(std::time::Duration::from_secs(1))
    .await
    .expect("a terminal barrier");
  assert!(terminal.is_committed());
  drop(terminal);
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
}

// ---------------------------------------------------------------------------
// Journal + files reconciliation (P1.4)
// ---------------------------------------------------------------------------

fn journal_at(stage: RestoreStage) -> RestoreJournal {
  RestoreJournal {
    schema_version: RESTORE_JOURNAL_SCHEMA_VERSION,
    operation_id: "op-1".to_string(),
    stage: stage.as_str().to_string(),
    candidate_filename: Some("rtwiki-backup-daily".to_string()),
    pre_restore_filename: Some("rtwiki.pre-restore-x.sqlite".to_string()),
    worker_state: JournalWorkerState::Closed,
    updated_at: "2026-12-20T00:00:00.000Z".to_string(),
  }
}

/// A data directory with an optional journal, preserved file and live database.
fn restore_dir(label: &str, stage: Option<RestoreStage>, live: bool, pre_restore: bool) -> PathBuf {
  let dir = temp_dir(label);
  if let Some(stage) = stage {
    write_restore_journal(&dir, &journal_at(stage)).expect("journal");
  }
  if pre_restore {
    std::fs::write(
      dir.join("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
      b"old",
    )
    .expect("pre-restore");
  }
  if live {
    std::fs::write(dir.join("rtwiki.sqlite"), b"live").expect("live");
  }
  dir
}

#[test]
fn a_destructive_journal_agrees_with_missing_files_and_refuses() {
  // Journal says files were being replaced, disk has no live DB but a
  // preserved copy: both agree that a recovery is needed.
  let dir = restore_dir(
    "journal-interrupted",
    Some(RestoreStage::CopyingCandidate),
    false,
    true,
  );
  let leftover = assess_restore_leftovers(&dir).expect("detected");
  assert!(matches!(leftover, RestoreLeftover::Interrupted { .. }));
  assert!(leftover.refuses_startup());
  match &leftover {
    RestoreLeftover::Interrupted { journal, .. } => {
      assert_eq!(
        journal.as_ref().map(|j| j.operation_id.as_str()),
        Some("op-1")
      );
    }
    other => panic!("{other:?}"),
  }
  assert!(interrupted_restore_message(&leftover).contains("op-1"));
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_destructive_journal_beside_a_live_database_is_ambiguous_and_refuses() {
  let dir = restore_dir(
    "journal-live",
    Some(RestoreStage::CopyingCandidate),
    true,
    true,
  );
  let leftover = assess_restore_leftovers(&dir).expect("detected");
  assert!(matches!(leftover, RestoreLeftover::Ambiguous { .. }));
  assert!(leftover.refuses_startup());
  assert!(ambiguous_restore_message(&leftover).contains("disagree"));
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_destructive_journal_with_no_file_at_all_is_ambiguous() {
  let dir = restore_dir(
    "journal-alone",
    Some(RestoreStage::PreservingLiveDatabase),
    false,
    false,
  );
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Ambiguous { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_terminal_journal_is_reported_with_a_live_database_and_refused_without_one() {
  for stage in [RestoreStage::Succeeded, RestoreStage::Failed] {
    let dir = restore_dir("journal-terminal-live", Some(stage), true, true);
    assert!(matches!(
      assess_restore_leftovers(&dir),
      Some(RestoreLeftover::Completed { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);

    let dir = restore_dir("journal-terminal-missing", Some(stage), false, true);
    assert!(matches!(
      assess_restore_leftovers(&dir),
      Some(RestoreLeftover::Ambiguous { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
  }
}

#[test]
fn a_needs_recovery_journal_refuses_both_with_and_without_the_live_file() {
  // Preserved copy and no live DB: the recovery both records ask for.
  let dir = restore_dir(
    "recovery-missing",
    Some(RestoreStage::NeedsRecovery),
    false,
    true,
  );
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Interrupted { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);

  // A live DB does not override "needs recovery": the user must verify it.
  let dir = restore_dir(
    "recovery-live",
    Some(RestoreStage::NeedsRecovery),
    true,
    true,
  );
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Ambiguous { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreadable_journal_is_ignored_without_restore_files_and_refused_with_them() {
  let dir = restore_dir("journal-corrupt-clean", None, true, false);
  std::fs::write(restore_journal_path(&dir), b"not json").expect("corrupt journal");
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Completed { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);

  let dir = restore_dir("journal-corrupt-files", None, false, true);
  std::fs::write(restore_journal_path(&dir), b"not json").expect("corrupt journal");
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Ambiguous { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_non_destructive_journal_with_a_live_database_is_only_reported() {
  let dir = restore_dir(
    "journal-accepted",
    Some(RestoreStage::Accepted),
    true,
    false,
  );
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Completed { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);

  let dir = restore_dir(
    "journal-accepted-missing",
    Some(RestoreStage::Accepted),
    false,
    false,
  );
  assert!(matches!(
    assess_restore_leftovers(&dir),
    Some(RestoreLeftover::Ambiguous { .. })
  ));
  let _ = std::fs::remove_dir_all(&dir);
}
