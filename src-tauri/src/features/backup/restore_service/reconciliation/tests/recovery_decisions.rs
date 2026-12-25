use super::super::*;
use super::helpers::{dir, migrated_database, operation, snapshot};
use crate::features::backup::restore_service::ledger::{ExecutionPhase, ManifestEntry};

/// R1: an unfinished quarantine is answered from the control ledger alone;
/// the live database is never opened (a read can checkpoint and delete the
/// WAL/SHM the quarantine manifest pinned).
#[test]
fn r1_unfinished_quarantine_is_decided_before_the_live_database_is_read() {
  let quarantine_dir = dir();
  let mut quarantined = operation("op-q", LedgerStage::Restoring, "o1", "r1");
  quarantined.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
  let decision = reconcile_startup_with(quarantine_dir.path(), snapshot(vec![quarantined]), |_| {
    panic!("the live database must not be opened while a quarantine is unfinished")
  });
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-q"
    ),
    "{decision:?}"
  );

  // The same ordering holds for a needs-recovery operation with a recorded
  // recovery artifact.
  let pending_dir = dir();
  let mut pending = operation("op-p", LedgerStage::NeedsRecovery, "o1", "r1");
  pending.preserved_filename = Some("rtwiki.pre-restore-1.sqlite".to_string());
  let decision = reconcile_startup_with(pending_dir.path(), snapshot(vec![pending]), |_| {
    panic!("the live database must not be opened while a recovery is pending")
  });
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-p"
    ),
    "{decision:?}"
  );

  // Without an unfinished recovery the live database is read normally.
  let plain_dir = dir();
  let called = std::cell::Cell::new(false);
  let decision = reconcile_startup_with(plain_dir.path(), snapshot(Vec::new()), |_| {
    called.set(true);
    GenerationState::Baseline
  });
  assert!(called.get(), "an ordinary startup reads the live database");
  assert_eq!(
    decision,
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// R1: every unresolved operation is inspected before the live database is
/// read, not only the newest: an older row's unfinished quarantine still
/// pinned live files byte-for-byte, so an ordinary newer row must not let the
/// read through.
#[test]
fn r1_an_older_unresolved_quarantine_blocks_the_live_read() {
  let dir = dir();
  let mut older = operation("op-older", LedgerStage::Restoring, "o1", "r1");
  older.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
  let newer = operation("op-newer", LedgerStage::Accepted, "r1", "r2");
  let decision = reconcile_startup_with(dir.path(), snapshot(vec![newer, older]), |_| {
    panic!("the live database must not be opened while an older quarantine is unfinished")
  });
  assert!(
    matches!(
      decision,
      StartupDecision::RecoveryRequired {
        operation_id: Some(ref id),
        ..
      } if id == "op-older"
    ),
    "{decision:?}"
  );
}

/// R1: two unresolved operations that both carry recovery evidence are
/// ambiguous. The one selection refuses them rather than ordering by row,
/// and startup fails closed with both ids named.
#[test]
fn r1_several_unresolved_quarantines_are_refused_as_ambiguous() {
  let dir = dir();
  let mut first = operation("op-first", LedgerStage::Restoring, "o1", "r1");
  first.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
  let mut second = operation("op-second", LedgerStage::Restoring, "o2", "r2");
  second.quarantine_filename = Some("rtwiki.restore-quarantine-2".to_string());
  let decision = reconcile_startup_with(dir.path(), snapshot(vec![second, first]), |_| {
    panic!("the live database must not be opened while recovery evidence is ambiguous")
  });
  assert!(
    matches!(
      decision,
      StartupDecision::FailClosed { ref detail }
        if detail.contains("op-first") && detail.contains("op-second")
    ),
    "{decision:?}"
  );
}

/// R2: the matrix settles a pre-destructive `NeedsRecovery` operation on the
/// original generation, but keeps demanding recovery after `preserving`,
/// and never promotes `NeedsRecovery` to success.
#[test]
fn r2_matrix_settles_only_pre_destructive_failures() {
  let dir = dir();
  let current = GenerationState::Value("o1".to_string());
  let mut early = operation("op-early", LedgerStage::NeedsRecovery, "o1", "r1");
  early.phase = ExecutionPhase::Staged;
  assert_eq!(
    decide_startup(dir.path(), &current, &snapshot(vec![early])),
    StartupDecision::RecordUnsuccessful {
      operation_id: "op-early".to_string()
    }
  );

  let mut late = operation("op-late", LedgerStage::NeedsRecovery, "o1", "r1");
  late.phase = ExecutionPhase::Preserving;
  assert!(matches!(
    decide_startup(dir.path(), &current, &snapshot(vec![late])),
    StartupDecision::RecoveryRequired { .. }
  ));

  let mut early = operation("op-early", LedgerStage::NeedsRecovery, "o1", "r1");
  early.phase = ExecutionPhase::Staged;
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("r1".to_string()),
      &snapshot(vec![early])
    ),
    StartupDecision::RecoveryRequired { .. }
  ));
}

/// R2 end to end: a pre-destructive failure with an intact original settles
/// as unsuccessful (full proof runs first) and the next start proceeds.
#[test]
fn r2_pre_destructive_failure_with_intact_original_settles() {
  let dir = dir();
  migrated_database(dir.path(), "o1");
  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let earlier = operation("op-0", LedgerStage::Accepted, "o0", "o1");
  ledger.record_accepted(&earlier).expect("op-0");
  // The preserved identity is the evidence the copy stage requires.
  ledger
    .record_preservation(
      "op-0",
      "rtwiki.pre-restore-fixture.sqlite",
      &"a".repeat(64),
      1,
      "t0",
    )
    .expect("op-0 preserved");
  ledger
    .update_stage("op-0", LedgerStage::Verifying, None, "t0")
    .expect("op-0 committed");
  ledger
    .record_terminal("op-0", LedgerStage::Succeeded, None, "t0")
    .expect("op-0 succeeded");
  let mut failed = operation("op-1", LedgerStage::NeedsRecovery, "o1", "r1");
  failed.phase = ExecutionPhase::Staged;
  ledger.record_accepted(&failed).expect("op-1");

  let decision = reconcile_startup(dir.path());
  assert_eq!(
    decision,
    StartupDecision::RecordUnsuccessful {
      operation_id: "op-1".to_string()
    }
  );
  apply_startup_decision(dir.path(), &decision).expect("apply");
  assert_eq!(
    reconcile_startup(dir.path()),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// R2: a failure after the preserving phase still requires exceptional
/// recovery, even when the live database carries the original generation.
#[test]
fn r2_post_preserving_failure_still_requires_recovery() {
  let dir = dir();
  migrated_database(dir.path(), "o1");
  let ledger = ControlLedger::init_new(dir.path()).expect("ledger");
  let mut failed = operation("op-1", LedgerStage::NeedsRecovery, "o1", "r1");
  failed.phase = ExecutionPhase::Preserving;
  failed.preserved_filename = Some("rtwiki.pre-restore-1.sqlite".to_string());
  failed.preserved_sha256 = Some("a".repeat(64));
  failed.preserved_size = Some(1);
  ledger.record_accepted(&failed).expect("op-1");

  assert!(matches!(
    reconcile_startup(dir.path()),
    StartupDecision::RecoveryRequired { .. }
  ));
}

/// R4: without an unresolved or successful operation, a non-baseline live
/// generation is unexplained and fails closed; the baseline proceeds.
#[test]
fn r4_an_unexplained_generation_fails_closed() {
  let dir = dir();
  let history = snapshot(vec![operation("op-1", LedgerStage::Failed, "o1", "r1")]);
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("unexplained".to_string()),
      &history
    ),
    StartupDecision::FailClosed { .. }
  ));
  assert_eq!(
    decide_startup(dir.path(), &GenerationState::Baseline, &history),
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// H2: an unfinished quarantine (directory name or manifest recorded) blocks
/// normal startup reconciliation even when the live generation matches.
#[test]
fn h2_startup_blocks_unfinished_quarantine_and_partial_manifest() {
  let dir = dir();
  let mut with_dir = operation("op-q1", LedgerStage::Restoring, "o1", "r1");
  with_dir.quarantine_filename = Some("rtwiki.restore-quarantine-1".to_string());
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("r1".to_string()),
      &snapshot(vec![with_dir])
    ),
    StartupDecision::RecoveryRequired { .. }
  ));

  let mut with_manifest = operation("op-q2", LedgerStage::Restoring, "o1", "r1");
  with_manifest.manifest = Some(vec![ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 128,
    sha256: "abc".to_string(),
  }]);
  assert!(matches!(
    decide_startup(
      dir.path(),
      &GenerationState::Value("o1".to_string()),
      &snapshot(vec![with_manifest])
    ),
    StartupDecision::RecoveryRequired { .. }
  ));
}

/// An unreadable ledger with unresolved restore files refuses before the
/// live database is opened: a read can checkpoint and delete the WAL/SHM an
/// unfinished quarantine pinned byte-for-byte. The documented degraded start
/// (serve with restore disabled) remains for a directory with no such
/// evidence.
#[test]
fn an_unreadable_ledger_with_unresolved_evidence_never_reads_the_live_database() {
  for artifact in [
    "rtwiki.restore-quarantine-1",
    super::super::super::staging::RESTORE_STAGING_FILENAME,
    super::super::super::file_ops::RESTORE_PARTIAL_FILENAME,
  ] {
    let dir = dir();
    let path = dir.path().join(artifact);
    if artifact.starts_with(super::super::super::leftovers::RESTORE_QUARANTINE_PREFIX) {
      std::fs::create_dir_all(&path).expect("quarantine dir");
    } else {
      std::fs::write(&path, b"artifact").expect("artifact file");
    }
    let decision = reconcile_startup_with(
      dir.path(),
      ControlLedgerRead::Unusable("corrupt".to_string()),
      |_| panic!("the live database must not be opened while unresolved files exist"),
    );
    assert!(
      matches!(decision, StartupDecision::FailClosed { .. }),
      "{artifact}: {decision:?}"
    );
  }

  // No unresolved evidence: the ledger is still never reset, but the
  // database may serve with restores disabled.
  let plain = dir();
  let decision = reconcile_startup_with(
    plain.path(),
    ControlLedgerRead::Unusable("corrupt".to_string()),
    |_| GenerationState::Baseline,
  );
  assert!(
    matches!(
      decision,
      StartupDecision::Proceed {
        restore_disabled: Some(_)
      }
    ),
    "{decision:?}"
  );
}

/// A missing ledger never authorizes opening the live database while
/// unresolved restore files exist: a read can checkpoint and delete the
/// WAL/SHM an unfinished quarantine pinned byte-for-byte.
#[test]
fn an_absent_ledger_with_unresolved_evidence_never_reads_the_live_database() {
  for artifact in [
    "rtwiki.restore-quarantine-1",
    super::super::super::staging::RESTORE_STAGING_FILENAME,
    super::super::super::file_ops::RESTORE_PARTIAL_FILENAME,
  ] {
    let dir = dir();
    let path = dir.path().join(artifact);
    if artifact.starts_with(super::super::super::leftovers::RESTORE_QUARANTINE_PREFIX) {
      std::fs::create_dir_all(&path).expect("quarantine dir");
    } else {
      std::fs::write(&path, b"artifact").expect("artifact file");
    }
    let decision = reconcile_startup_with(dir.path(), ControlLedgerRead::Absent, |_| {
      panic!("the live database must not be opened while unresolved files exist")
    });
    assert!(
      matches!(decision, StartupDecision::FailClosed { .. }),
      "{artifact}: {decision:?}"
    );
  }
}

/// A missing ledger with no restore files is still the fresh-install path:
/// the matrix reads the live database and proceeds exactly as before.
#[test]
fn an_absent_ledger_without_artifacts_still_proceeds() {
  let dir = dir();
  let called = std::cell::Cell::new(false);
  let decision = reconcile_startup_with(dir.path(), ControlLedgerRead::Absent, |_| {
    called.set(true);
    GenerationState::Baseline
  });
  assert!(
    called.get(),
    "an ordinary fresh start reads the live database"
  );
  assert_eq!(
    decision,
    StartupDecision::Proceed {
      restore_disabled: None
    }
  );
}

/// A directory that cannot be inspected is uncertainty, not the absence of
/// evidence: the guard refuses and never opens the live database.
#[test]
fn an_uninspectable_data_directory_is_treated_as_evidence() {
  let dir = dir();
  let not_a_directory = dir.path().join("not-a-directory");
  std::fs::write(&not_a_directory, b"a file where the data directory belongs").expect("blocker");
  let decision = reconcile_startup_with(&not_a_directory, ControlLedgerRead::Absent, |_| {
    panic!("the live database must not be opened when the restore files cannot be inspected")
  });
  assert!(
    matches!(decision, StartupDecision::FailClosed { .. }),
    "{decision:?}"
  );
}
