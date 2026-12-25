use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use super::helpers::*;

#[test]
fn h3_zero_row_updates_fail_closed_and_idempotent_terminal_repeats_succeed() {
  let dir1 = TempDir::new("h3-missing-stage");
  let ledger1 = ControlLedger::init_new(dir1.path()).expect("init");
  assert!(
    ledger1
      .update_stage("does-not-exist", LedgerStage::Staged, None, "t1")
      .is_err(),
    "0-row update_stage must fail closed"
  );

  let dir2 = TempDir::new("h3-idempotent-terminal");
  let ledger2 = ControlLedger::init_new(dir2.path()).expect("init");
  ledger2
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  assert!(ledger2
    .record_terminal("op-1", LedgerStage::Failed, Some("boom"), "t1")
    .expect("first terminal write"));
  // Exact same terminal stage is idempotent (`Ok(false)`).
  assert!(!ledger2
    .record_terminal("op-1", LedgerStage::Failed, Some("boom"), "t2")
    .expect("idempotent repeat"));
  // Conflicting terminal stage fails closed.
  assert!(
    ledger2
      .record_terminal("op-1", LedgerStage::Succeeded, None, "t3")
      .is_err(),
    "conflicting terminal write must fail closed"
  );
}

/// R2: a terminal write never overwrites the durable execution phase, so
/// the last stage an operation reached survives settlement.
#[test]
fn r2_terminal_writes_keep_the_last_execution_phase() {
  let dir = TempDir::new("r2-phase");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  ledger
    .update_stage("op-1", LedgerStage::Staged, None, "t1")
    .expect("staged");
  assert!(ledger
    .record_terminal(
      "op-1",
      LedgerStage::NeedsRecovery,
      Some("close failed"),
      "t2"
    )
    .expect("terminal"));
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(operation.stage, LedgerStage::NeedsRecovery);
  assert_eq!(
    operation.phase,
    ExecutionPhase::Staged,
    "the terminal write must not overwrite the phase"
  );
}

/// R6: the exceptional-recovery phase and its preserved-file manifest are
/// durable, merge across resumes, and survive the terminal settlement.
#[test]
fn r6_recovery_phase_manifest_merges_and_survives_settlement() {
  let dir = TempDir::new("r6-phase");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  needing_recovery(&ledger, "op-1");
  ledger
    .record_quarantine(
      "op-1",
      "rtwiki.restore-quarantine-1",
      &[ManifestEntry {
        name: DATABASE_FILENAME.to_string(),
        size: 5,
        sha256: "dd".repeat(32),
      }],
      "t0",
    )
    .expect("quarantine plan");
  let first = ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 1,
    sha256: "aa".repeat(32),
  };
  assert_eq!(
    ledger
      .record_recovery("op-1", std::slice::from_ref(&first), "t1")
      .expect("first recovery record"),
    vec![first.clone()]
  );
  let second = ManifestEntry {
    name: format!("{DATABASE_FILENAME}-wal"),
    size: 2,
    sha256: "bb".repeat(32),
  };
  let merged = ledger
    .record_recovery("op-1", std::slice::from_ref(&second), "t2")
    .expect("merged recovery record");
  assert_eq!(merged, vec![first.clone(), second.clone()]);
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(operation.phase, ExecutionPhase::Recovering);
  assert_eq!(operation.recovery_manifest, Some(merged));

  // Terminal settlement keeps the recovery phase.
  assert!(ledger
    .resolve_terminal("op-1", LedgerStage::Failed, None, "t3")
    .expect("terminal"));
  assert_eq!(
    ledger.find("op-1").expect("read").expect("present").phase,
    ExecutionPhase::Recovering
  );

  // A conflicting identity for an already recorded name is refused.
  let other = TempDir::new("r6-conflict");
  let other_ledger = ControlLedger::init_new(other.path()).expect("init");
  needing_recovery(&other_ledger, "op-2");
  other_ledger
    .record_quarantine("op-2", "rtwiki.restore-quarantine-2", &[], "t0")
    .expect("quarantine plan");
  other_ledger
    .record_recovery("op-2", std::slice::from_ref(&first), "t1")
    .expect("recorded");
  let conflicting = ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 9,
    sha256: "cc".repeat(32),
  };
  assert!(
    other_ledger
      .record_recovery("op-2", std::slice::from_ref(&conflicting), "t2")
      .is_err(),
    "a different identity for the same recorded name must be refused"
  );
}

/// The recovery manifest is written through the same validator the read
/// contract applies: an entry with a non-bare name or an invalid hash is
/// refused before anything is written, so it can never become a row the
/// reader rejects.
#[test]
fn recovery_manifest_entries_are_validated_before_they_are_written() {
  let dir = TempDir::new("recovery-validation");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  needing_recovery(&ledger, "op-1");
  ledger
    .record_quarantine(
      "op-1",
      "rtwiki.restore-quarantine-1",
      &[ManifestEntry {
        name: DATABASE_FILENAME.to_string(),
        size: 2,
        sha256: "bb".repeat(32),
      }],
      "t0",
    )
    .expect("quarantine plan");
  for (label, entry) in [
    (
      "a name that escapes the directory",
      ManifestEntry {
        name: "..\\rtwiki.sqlite".to_string(),
        size: 1,
        sha256: "aa".repeat(32),
      },
    ),
    (
      "a drive-prefixed name",
      ManifestEntry {
        name: "C:rtwiki.sqlite".to_string(),
        size: 1,
        sha256: "aa".repeat(32),
      },
    ),
    (
      "an invalid SHA-256",
      ManifestEntry {
        name: DATABASE_FILENAME.to_string(),
        size: 1,
        sha256: "not-a-hash".to_string(),
      },
    ),
  ] {
    let err = ledger
      .record_recovery("op-1", std::slice::from_ref(&entry), "t1")
      .expect_err(label);
    assert!(err.0.contains("recovery manifest"), "{label}: {err:?}");
    // Nothing became an unreadable row: the history still validates and the
    // refused entry was never merged.
    match inspect_control_ledger(dir.path()) {
      ControlLedgerRead::Ready(snapshot) => {
        assert_eq!(
          snapshot.find("op-1").expect("record").recovery_manifest,
          None,
          "{label}: the refused entry must not be recorded"
        );
      }
      other => panic!("{label}: a refused write must not corrupt the ledger: {other:?}"),
    }
    // The refusal is not a write failure: the ledger is not latched.
    assert!(ledger.find("op-1").is_ok(), "{label}: still readable");
  }
  // A valid entry still records on the same ledger.
  let valid = ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 3,
    sha256: "cc".repeat(32),
  };
  assert_eq!(
    ledger
      .record_recovery("op-1", std::slice::from_ref(&valid), "t2")
      .expect("a valid entry still records"),
    vec![valid]
  );
}
