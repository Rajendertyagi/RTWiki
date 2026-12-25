use super::super::validation::*;
use super::super::*;
use super::helpers::*;
use crate::core::config::DATABASE_FILENAME;

#[test]
fn the_bare_name_contract_refuses_every_escaping_shape() {
  for refused in [
    "",
    ".",
    "..",
    "../rtwiki.sqlite",
    "..\\rtwiki.sqlite",
    "backups/rtwiki.sqlite",
    "backups\\rtwiki.sqlite",
    "/etc/passwd",
    "rtwiki.sqlite:stream",
    "C:",
    "C:rtwiki.sqlite",
    "C:\\rtwiki.sqlite",
    "\\\\server\\share\\rtwiki.sqlite",
  ] {
    assert!(!is_bare_name(refused), "{refused:?} must be refused");
  }
  for accepted in [
    // Only the exact `..` component escapes its parent; `..foo` is one
    // ordinary file name.
    "..foo",
    "rtwiki.sqlite",
    "rtwiki.sqlite-wal",
    "rtwiki-backup-daily",
    "rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
    "rtwiki.restore-quarantine-0123456789abcdef",
    "notes.txt",
  ] {
    assert!(is_bare_name(accepted), "{accepted:?} must be accepted");
  }
}

/// The copy/verify stages carry the preserved identity on both sides of the
/// contract: the writer cannot reach them without it, and the reader refuses
/// an active row that was injected without it.
#[test]
fn an_active_restoring_or_verifying_record_without_preservation_is_refused_on_read_and_write() {
  for stage in [LedgerStage::Restoring, LedgerStage::Verifying] {
    // Write side: neither a direct record nor a stage update can write it.
    let write_dir = TempDir::new(&format!("active-write-{stage}"));
    let write_ledger = ControlLedger::init_new(write_dir.path()).expect("init");
    let mut malformed = record("op-malformed", stage);
    malformed.phase = ExecutionPhase::from_stage(stage).expect("an execution stage");
    assert!(
      write_ledger.record_accepted(&malformed).is_err(),
      "a {stage} record without the preserved identity must not be written"
    );
    write_ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    assert!(
      write_ledger
        .update_stage("op-1", stage, None, "t1")
        .is_err(),
      "{stage} must not be reached without the preserved identity"
    );

    // Read side: the same row written directly is unusable history.
    let read_dir = TempDir::new(&format!("active-read-{stage}"));
    let read_ledger = ControlLedger::init_new(read_dir.path()).expect("init");
    read_ledger
      .record_accepted(&record("op-1", LedgerStage::Accepted))
      .expect("accepted");
    corrupt_row(
      read_dir.path(),
      &format!(
        "UPDATE restore_operations SET stage = '{stage}', phase = '{stage}' \
         WHERE operation_id = 'op-1'"
      ),
    );
    assert!(
      matches!(
        inspect_control_ledger(read_dir.path()),
        ControlLedgerRead::Unusable(_)
      ),
      "{stage} without the preserved identity must be refused on read"
    );
    assert!(
      ControlLedger::open_existing(read_dir.path()).is_err(),
      "admission must refuse the same history"
    );
  }
}

/// Recovery restores the preserved snapshot and records into the
/// quarantine: both are prerequisites of the write, and the reader refuses a
/// row that carries a recovery manifest without them.
#[test]
fn a_recovery_without_its_preservation_or_quarantine_is_refused_on_read_and_write() {
  let entries = vec![ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 1,
    sha256: "aa".repeat(32),
  }];
  let quarantine = vec![ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 2,
    sha256: "bb".repeat(32),
  }];

  // Write side: no preserved identity.
  let no_preserved = TempDir::new("recovery-write-no-preserved");
  let ledger = ControlLedger::init_new(no_preserved.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
    .expect("accepted");
  assert!(
    ledger.record_recovery("op-1", &entries, "t1").is_err(),
    "recovery without the preserved identity must be refused"
  );

  // Write side: preserved identity, but no quarantine plan.
  let no_quarantine = TempDir::new("recovery-write-no-quarantine");
  let ledger = ControlLedger::init_new(no_quarantine.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&ledger, "op-1");
  assert!(
    ledger.record_recovery("op-1", &entries, "t1").is_err(),
    "recovery without the quarantine plan must be refused"
  );

  // Read side: a recovery manifest without the preserved identity.
  let read_no_preserved = TempDir::new("recovery-read-no-preserved");
  let ledger = ControlLedger::init_new(read_no_preserved.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
    .expect("accepted");
  corrupt_row(
    read_no_preserved.path(),
    "UPDATE restore_operations SET phase = 'recovering', recovery_manifest = '[]' \
     WHERE operation_id = 'op-1'",
  );
  assert!(
    matches!(
      inspect_control_ledger(read_no_preserved.path()),
      ControlLedgerRead::Unusable(_)
    ),
    "a recovery manifest without the preserved identity must be refused on read"
  );

  // Read side: preserved identity, recovery manifest, but no quarantine.
  let read_no_quarantine = TempDir::new("recovery-read-no-quarantine");
  let ledger = ControlLedger::init_new(read_no_quarantine.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&ledger, "op-1");
  corrupt_row(
    read_no_quarantine.path(),
    "UPDATE restore_operations SET phase = 'recovering', recovery_manifest = '[]' \
     WHERE operation_id = 'op-1'",
  );
  assert!(
    matches!(
      inspect_control_ledger(read_no_quarantine.path()),
      ControlLedgerRead::Unusable(_)
    ),
    "a recovery manifest without the quarantine plan must be refused on read"
  );

  // A fully recorded recovery history is readable and admitted.
  let valid = TempDir::new("recovery-valid");
  let ledger = ControlLedger::init_new(valid.path()).expect("init");
  needing_recovery(&ledger, "op-1");
  ledger
    .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &quarantine, "t1")
    .expect("quarantine plan");
  let merged = ledger
    .record_recovery("op-1", &entries, "t2")
    .expect("recovery");
  assert_eq!(merged, entries);
  match inspect_control_ledger(valid.path()) {
    ControlLedgerRead::Ready(snapshot) => {
      let operation = snapshot.find("op-1").expect("record");
      assert_eq!(operation.phase, ExecutionPhase::Recovering);
      assert_eq!(operation.recovery_manifest.as_ref(), Some(&entries));
    }
    other => panic!("a valid recovery history must be usable: {other:?}"),
  }
  ControlLedger::open_existing(valid.path()).expect("admission accepts the recovery history");
}

/// H4: retention pruning never deletes the newest `Succeeded` row even when

#[test]
fn r3_a_valid_history_passes_validation() {
  let dir = TempDir::new("r3-valid");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  ledger
    .update_stage("op-1", LedgerStage::Staged, None, "t1")
    .expect("staged");
  ledger
    .update_stage("op-1", LedgerStage::Preserving, None, "t2")
    .expect("preserving");
  ledger
    .record_preservation(
      "op-1",
      "rtwiki.pre-restore-x.sqlite",
      &"a".repeat(64),
      10,
      "t3",
    )
    .expect("preserved");
  ledger
    .update_stage("op-1", LedgerStage::Restoring, None, "t4")
    .expect("restoring");
  ledger
    .update_stage("op-1", LedgerStage::Verifying, None, "t5")
    .expect("verifying");
  ledger
    .record_terminal("op-1", LedgerStage::Succeeded, None, "t6")
    .expect("succeeded");
  match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => assert_eq!(snapshot.operations.len(), 1),
    other => panic!("a valid history must be usable: {other:?}"),
  }
  ControlLedger::open_existing(dir.path()).expect("admission accepts a valid history");
}

/// R3: a terminal row whose phase contradicts its outcome makes the whole
/// history unusable, and admission refuses exactly like inspection does.
#[test]
fn r3_a_malformed_terminal_row_is_unusable_and_refuses_admission() {
  let dir = TempDir::new("r3-terminal");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  // `succeeded` while the last phase is still `accepted`: an illegal
  // transition, because the copy never committed.
  corrupt_row(
    dir.path(),
    "UPDATE restore_operations SET stage = 'succeeded' WHERE operation_id = 'op-1'",
  );
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(
    ControlLedger::open_existing(dir.path()).is_err(),
    "admission must refuse the same history startup reported"
  );
}

/// R3: `succeeded` without a restored generation is not a complete outcome.
#[test]
fn r3_a_succeeded_row_without_a_restored_generation_is_unusable() {
  let dir = TempDir::new("r3-no-restored");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  corrupt_row(
    dir.path(),
    "UPDATE restore_operations SET stage = 'succeeded', phase = 'verifying', \
     restored_generation = '' WHERE operation_id = 'op-1'",
  );
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(ControlLedger::open_existing(dir.path()).is_err());
}

/// R3: the phase may never be behind the stage the row records.
#[test]
fn r3_a_phase_behind_the_stage_is_unusable() {
  let dir = TempDir::new("r3-phase");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  corrupt_row(
    dir.path(),
    "UPDATE restore_operations SET stage = 'verifying' WHERE operation_id = 'op-1'",
  );
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(ControlLedger::open_existing(dir.path()).is_err());
}

/// R3: `needs_recovery` is terminal for execution. It can only be resolved
/// to a settled outcome, never moved back to an execution stage.
#[test]
fn r3_needs_recovery_never_moves_back_to_an_execution_stage() {
  let dir = TempDir::new("r3-terminal-forever");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  ledger
    .record_terminal("op-1", LedgerStage::NeedsRecovery, Some("closed"), "t1")
    .expect("needs recovery");
  assert!(
    ledger
      .update_stage("op-1", LedgerStage::Staged, None, "t2")
      .is_err(),
    "a terminal stage must never move back"
  );

  // The failed write latches this ledger, so the legal exit is checked on
  // a fresh history.
  let other = TempDir::new("r3-terminal-resolve");
  let resolved = ControlLedger::init_new(other.path()).expect("init");
  resolved
    .record_accepted(&record("op-2", LedgerStage::Accepted))
    .expect("accepted");
  resolved
    .record_terminal("op-2", LedgerStage::NeedsRecovery, Some("closed"), "t1")
    .expect("needs recovery");
  assert!(resolved
    .resolve_terminal("op-2", LedgerStage::Failed, Some("resolved"), "t3")
    .expect("the operator resolution is the only exit"));
  assert_eq!(
    resolved.find("op-2").expect("read").expect("present").stage,
    LedgerStage::Failed
  );
}

/// The progression is enforced by the ledger, not by its callers: a stage
/// never moves backward.
#[test]
fn a_backward_stage_transition_is_refused() {
  let dir = TempDir::new("backward");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  ledger
    .update_stage("op-1", LedgerStage::Staged, None, "t1")
    .expect("staged");
  ledger
    .update_stage("op-1", LedgerStage::Preserving, None, "t2")
    .expect("preserving");
  let err = ledger
    .update_stage("op-1", LedgerStage::Staged, None, "t3")
    .expect_err("a stage never moves backward");
  assert!(
    err.0.contains("no rows") || err.0.contains("no row"),
    "{err:?}"
  );
  assert_eq!(
    ledger.find("op-1").expect("read").expect("present").stage,
    LedgerStage::Preserving,
    "the refused transition changed nothing"
  );
}

/// A transition that would skip the evidence recovery depends on is refused:
/// the copy and verify stages require the durable preserved identity.
#[test]
fn a_stage_transition_without_its_required_evidence_is_refused() {
  let dir = TempDir::new("skip-evidence");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  assert!(
    ledger
      .update_stage("op-1", LedgerStage::Verifying, None, "t1")
      .is_err(),
    "the verify stage cannot be reached without the preserved identity"
  );
  assert_eq!(
    ledger.find("op-1").expect("read").expect("present").stage,
    LedgerStage::Accepted
  );
}

/// A terminal stage is written only by the terminal record, never by a
/// stage update.
#[test]
fn a_stage_update_cannot_write_a_terminal_stage() {
  let dir = TempDir::new("terminal-via-stage");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  for stage in [
    LedgerStage::Succeeded,
    LedgerStage::Failed,
    LedgerStage::NeedsRecovery,
  ] {
    assert!(
      ledger.update_stage("op-1", stage, None, "t1").is_err(),
      "{stage} is written by the terminal record"
    );
  }
}

/// The success invariant holds on both sides: a success without a preserved
/// identity is refused at write time, and the same row injected directly is
/// refused at read time (never a silently accepted history).
#[test]
fn a_success_without_preservation_is_refused_on_write_and_read() {
  let dir = TempDir::new("success-no-preservation");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  ledger
    .update_stage("op-1", LedgerStage::Preserving, None, "t1")
    .expect("preserving");
  let err = ledger
    .record_terminal("op-1", LedgerStage::Succeeded, None, "t2")
    .expect_err("a success without the preserved identity is not writable");
  assert!(
    err.0.contains("no rows") || err.0.contains("no row"),
    "{err:?}"
  );
  // The read contract refuses the same row even if it is written directly.
  corrupt_row(
    dir.path(),
    "UPDATE restore_operations SET stage = 'succeeded', phase = 'verifying' \
     WHERE operation_id = 'op-1'",
  );
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Unusable(_)
  ));
}

/// A success cannot be recorded before the copy could have committed, even
/// with a preserved identity: the phase is the evidence of that step.
#[test]
fn a_success_before_the_copy_committed_is_refused_on_write() {
  let dir = TempDir::new("success-too-early");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&ledger, "op-1");
  let err = ledger
    .record_terminal("op-1", LedgerStage::Succeeded, None, "t2")
    .expect_err("the copy never committed");
  assert!(
    err.0.contains("no rows") || err.0.contains("no row"),
    "{err:?}"
  );
}
