use super::super::*;
use super::helpers::*;
use crate::core::config::DATABASE_FILENAME;

#[test]
fn record_accepted_refuses_a_contract_violating_record() {
  let dir = TempDir::new("record-contract");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  let mut malformed = record("op-1", LedgerStage::Accepted);
  malformed.candidate_filename = Some("backups\\rtwiki-backup-daily".to_string());
  let err = ledger
    .record_accepted(&malformed)
    .expect_err("a candidate that is a path is refused");
  assert!(err.0.contains("bare file name"), "{err:?}");
  // Nothing was written, and the refusal did not latch the ledger.
  match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => {
      assert!(!snapshot.has_history(), "no row for a refused record")
    }
    other => panic!("expected the empty ready ledger: {other:?}"),
  }
  ledger
    .record_accepted(&record("op-2", LedgerStage::Accepted))
    .expect("the ledger still accepts a valid record");
}

#[test]
fn the_manifest_round_trips_through_the_one_table() {
  let dir = TempDir::new("manifest");
  let ledger = ControlLedger::open(dir.path()).expect("open");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  let manifest = vec![
    ManifestEntry {
      name: "rtwiki.sqlite".to_string(),
      size: 4096,
      sha256: "aa".repeat(32),
    },
    ManifestEntry {
      name: "rtwiki.sqlite-wal".to_string(),
      size: 12,
      sha256: "bb".repeat(32),
    },
  ];
  // A quarantine plan restores the preserved database, so its identity is
  // recorded first - the ledger refuses a plan without it.
  preserve(&ledger, "op-1");
  ledger
    .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &manifest, "t")
    .expect("quarantine");
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(operation.manifest, Some(manifest));
  assert_eq!(
    operation.quarantine_filename.as_deref(),
    Some("rtwiki.restore-quarantine-1")
  );
}

/// C4: `open_existing` refuses a missing ledger and never creates the file.
#[test]
fn c4_open_existing_refuses_missing_ledger_without_creating_it() {
  let dir = TempDir::new("c4-open-existing");
  let err = ControlLedger::open_existing(dir.path()).expect_err("missing ledger must fail");
  assert!(err.contains("missing"), "{err}");
  assert!(
    !control_ledger_path(dir.path()).exists(),
    "open_existing must never create the ledger file"
  );
}

// H2: malformed manifest JSON fails closed instead of silently reading as None.

/// An ordinary stage update never touches a recovery row; `resolve_terminal` is its only exit.
#[test]
fn an_ordinary_stage_update_never_touches_a_recovery_row() {
  let dir = TempDir::new("recovery-stage");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  // A non-terminal row with the preserved identity and quarantine plan that
  // recovery records into.
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&ledger, "op-1");
  ledger
    .record_quarantine("op-1", "rtwiki.restore-quarantine-1", &[], "t0")
    .expect("quarantine plan");
  let entry = ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 1,
    sha256: "aa".repeat(32),
  };
  ledger
    .record_recovery("op-1", std::slice::from_ref(&entry), "t1")
    .expect("recovery recorded");
  assert!(
    ledger
      .update_stage("op-1", LedgerStage::Restoring, None, "t2")
      .is_err(),
    "an ordinary stage update must not touch a recovery row"
  );
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(
    operation.stage,
    LedgerStage::Preserving,
    "the stage is unchanged"
  );
  assert_eq!(operation.phase, ExecutionPhase::Recovering);
  assert_eq!(operation.recovery_manifest, Some(vec![entry.clone()]));
  assert!(
    matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Ready(_)
    ),
    "the row is still consistent for the reader"
  );

  // The exit: on a fresh history (the refused update latched the first one)
  // the terminal resolution settles the recovery row.
  let other = TempDir::new("recovery-stage-exit");
  let resolved = ControlLedger::init_new(other.path()).expect("init");
  resolved
    .record_accepted(&record("op-2", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&resolved, "op-2");
  resolved
    .record_quarantine("op-2", "rtwiki.restore-quarantine-2", &[], "t0")
    .expect("quarantine plan");
  resolved
    .record_recovery("op-2", std::slice::from_ref(&entry), "t1")
    .expect("recovery recorded");
  assert!(resolved
    .resolve_terminal("op-2", LedgerStage::Failed, None, "t2")
    .expect("the terminal resolution is the only exit"));
  assert_eq!(
    resolved.find("op-2").expect("read").expect("present").stage,
    LedgerStage::Failed
  );
}

/// An operation frozen in exceptional recovery at stage `preserving`:
/// exactly the row an ordinary writer must never mutate. Returns the recorded

#[test]
fn record_preservation_never_touches_a_recovery_row() {
  let dir = TempDir::new("recovery-preservation");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  let entry = recovering_row(&ledger, "op-1");
  let refused = ledger
    .record_preservation(
      "op-1",
      "rtwiki.pre-restore-other.sqlite",
      &"b".repeat(64),
      2,
      "t2",
    )
    .expect_err("a recovery row is frozen");
  assert!(
    refused.0.contains("no rows") || refused.0.contains("no row"),
    "{refused:?}"
  );
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(
    operation.stage,
    LedgerStage::Preserving,
    "the stage is kept"
  );
  assert_eq!(
    operation.phase,
    ExecutionPhase::Recovering,
    "the recovery phase is never overwritten"
  );
  assert_eq!(
    operation.preserved_filename.as_deref(),
    Some("rtwiki.pre-restore-fixture.sqlite"),
    "the identity recovery restores from is never replaced"
  );
  let expected_sha = "a".repeat(64);
  assert_eq!(
    operation.preserved_sha256.as_deref(),
    Some(expected_sha.as_str())
  );
  assert_eq!(operation.preserved_size, Some(1));
  assert_eq!(operation.recovery_manifest, Some(vec![entry]));
  assert!(
    matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Ready(_)
    ),
    "the row must stay readable"
  );
}

/// The quarantine writer is frozen out of a recovery row: it must never
/// replace the plan the recovery manifest was recorded against.
#[test]
fn record_quarantine_never_replaces_a_recovery_rows_plan() {
  let dir = TempDir::new("recovery-quarantine");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  let entry = recovering_row(&ledger, "op-1");
  let replacement = vec![ManifestEntry {
    name: DATABASE_FILENAME.to_string(),
    size: 9,
    sha256: "cc".repeat(32),
  }];
  let refused = ledger
    .record_quarantine("op-1", "rtwiki.restore-quarantine-2", &replacement, "t2")
    .expect_err("a recovery row is frozen");
  assert!(
    refused.0.contains("no rows") || refused.0.contains("no row"),
    "{refused:?}"
  );
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(
    operation.quarantine_filename.as_deref(),
    Some("rtwiki.restore-quarantine-1"),
    "the recorded quarantine is never replaced"
  );
  assert_eq!(operation.manifest, Some(Vec::new()));
  assert_eq!(operation.recovery_manifest, Some(vec![entry]));
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Ready(_)
  ));
}

/// The ordinary terminal writer is frozen out of a recovery row:
/// `resolve_terminal` is its only exit.
#[test]
fn record_terminal_never_settles_a_recovery_row() {
  let dir = TempDir::new("recovery-terminal");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  let entry = recovering_row(&ledger, "op-1");
  let refused = ledger
    .record_terminal(
      "op-1",
      LedgerStage::Failed,
      Some("ordinary settlement"),
      "t2",
    )
    .expect_err("only resolve_terminal exits a recovery row");
  assert!(
    refused.0.contains("no rows") || refused.0.contains("no row"),
    "{refused:?}"
  );
  let operation = ledger.find("op-1").expect("read").expect("present");
  assert_eq!(
    operation.stage,
    LedgerStage::Preserving,
    "it stays unresolved"
  );
  assert_eq!(operation.phase, ExecutionPhase::Recovering);
  assert_eq!(operation.recovery_manifest, Some(vec![entry]));
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Ready(_)
  ));

  // The documented exit still settles a recovery row.
  let other = TempDir::new("recovery-terminal-exit");
  let resolved = ControlLedger::init_new(other.path()).expect("init");
  recovering_row(&resolved, "op-2");
  assert!(resolved
    .resolve_terminal("op-2", LedgerStage::Failed, None, "t2")
    .expect("resolve_terminal exits the frozen row"));
}
