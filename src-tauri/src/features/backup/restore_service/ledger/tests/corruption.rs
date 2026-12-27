use super::super::connection::*;
use super::super::*;
use super::helpers::*;
use crate::core::config::{RESTORE_CONTROL_RETAINED_OPERATIONS, RESTORE_CONTROL_SCHEMA_VERSION};
use crate::core::db::pragmas::{read_pragma, SYNCHRONOUS_FULL};
use rusqlite::Connection;

#[test]
fn a_missing_ledger_is_absent_and_the_first_write_creates_it() {
  let dir = TempDir::new("create");
  assert_eq!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Absent
  );
  let ledger = ControlLedger::open(dir.path()).expect("open creates");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("accepted");
  match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => {
      assert_eq!(snapshot.operations.len(), 1);
      assert_eq!(snapshot.operations[0].operation_id, "op-1");
    }
    other => panic!("expected a ready ledger: {other:?}"),
  }
  // The settings really are applied and verified on every connection.
  let conn = open_control_connection(&control_ledger_path(dir.path()), false).expect("read");
  assert_eq!(read_pragma(&conn, "synchronous"), Some(SYNCHRONOUS_FULL));
}

#[test]
fn a_corrupt_or_empty_ledger_fails_closed_and_is_never_reset() {
  let dir = TempDir::new("corrupt");
  std::fs::write(control_ledger_path(dir.path()), b"not a database").expect("corrupt");
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Unusable(_)
  ));
  assert!(ControlLedger::open(dir.path()).is_err());
  // The file was not replaced by an empty ledger.
  assert_eq!(
    std::fs::read(control_ledger_path(dir.path())).expect("kept"),
    b"not a database"
  );
}

#[test]
fn a_partially_initialized_ledger_is_refused_not_read_as_empty() {
  let dir = TempDir::new("partial");
  // A real SQLite file in WAL mode with the right table but no schema
  // version is what a crashed initialization leaves; it must never count as
  // empty history.
  {
    let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
    conn
      .query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
      })
      .expect("wal");
    conn
      .execute_batch(CREATE_OPERATIONS_TABLE)
      .expect("table only");
  }
  let read = inspect_control_ledger(dir.path());
  assert!(
    matches!(read, ControlLedgerRead::Uninitialized(ref detail) if detail.contains("schema version")),
    "{read:?}"
  );
  assert!(ControlLedger::open(dir.path()).is_err());
}

#[test]
fn an_unknown_schema_version_is_refused() {
  let dir = TempDir::new("future");
  {
    let conn = Connection::open(control_ledger_path(dir.path())).expect("create");
    conn
      .execute_batch(&format!(
        "{CREATE_OPERATIONS_TABLE}; PRAGMA user_version = {}",
        RESTORE_CONTROL_SCHEMA_VERSION + 1
      ))
      .expect("future ledger");
  }
  assert!(matches!(
    inspect_control_ledger(dir.path()),
    ControlLedgerRead::Uninitialized(_)
  ));
}

#[test]
fn only_the_newest_unresolved_operation_decides_and_history_keeps_successes() {
  let dir = TempDir::new("newest");
  let ledger = ControlLedger::open(dir.path()).expect("open");
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("op-1");
  preserve(&ledger, "op-1");
  ledger
    .update_stage("op-1", LedgerStage::Verifying, None, "t0")
    .expect("op-1 reached the committed copy");
  ledger
    .record_terminal("op-1", LedgerStage::Succeeded, None, "t1")
    .expect("settle op-1");
  ledger
    .record_accepted(&record("op-2", LedgerStage::Accepted))
    .expect("op-2");
  ledger
    .record_terminal("op-2", LedgerStage::NeedsRecovery, Some("preserved"), "t2")
    .expect("needs recovery");
  ledger
    .record_accepted(&record("op-3", LedgerStage::Accepted))
    .expect("op-3");

  let snapshot = match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => snapshot,
    other => panic!("{other:?}"),
  };
  // op-3 is the newest unresolved, not op-2 (older) and not op-1 (settled).
  assert_eq!(
    snapshot
      .newest_unresolved()
      .map(|op| op.operation_id.as_str()),
    Some("op-3")
  );
  assert_eq!(
    snapshot.newest_success().map(|op| op.operation_id.as_str()),
    Some("op-1")
  );
  // A contradictory terminal write fails closed and never overwrites the first.
  assert!(ledger
    .record_terminal("op-2", LedgerStage::Succeeded, None, "t3")
    .is_err());
  assert_eq!(
    ledger.find("op-2").expect("read").map(|op| op.stage),
    Some(LedgerStage::NeedsRecovery)
  );
}

#[test]
fn retention_prunes_only_terminal_operations() {
  let dir = TempDir::new("retention");
  let ledger = ControlLedger::open(dir.path()).expect("open");
  // One unresolved operation older than a full window of terminal ones.
  ledger
    .record_accepted(&record("unresolved", LedgerStage::Accepted))
    .expect("unresolved");
  for index in 0..(RESTORE_CONTROL_RETAINED_OPERATIONS + 5) {
    let id = format!("op-{index}");
    ledger
      .record_accepted(&record(&id, LedgerStage::Accepted))
      .expect("accepted");
    preserve(&ledger, &id);
    ledger
      .update_stage(&id, LedgerStage::Verifying, None, "t")
      .expect("committed copy");
    ledger
      .record_terminal(&id, LedgerStage::Succeeded, None, "t")
      .expect("terminal");
  }
  let snapshot = match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => snapshot,
    other => panic!("{other:?}"),
  };
  assert!(
    snapshot.find("unresolved").is_some(),
    "an unresolved operation is never pruned"
  );
  let terminal = snapshot
    .operations
    .iter()
    .filter(|op| op.stage.is_settled())
    .count();
  assert_eq!(terminal, RESTORE_CONTROL_RETAINED_OPERATIONS);
}

#[test]
fn a_failed_write_latches_the_refusal() {
  let dir = TempDir::new("latch");
  let ledger = ControlLedger::open(dir.path()).expect("open");
  // A duplicate primary key makes the write fail.
  ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect("first");
  let failure = ledger
    .record_accepted(&record("op-1", LedgerStage::Accepted))
    .expect_err("duplicate id fails");
  assert!(
    failure.0.contains("UNIQUE") || failure.0.contains("constraint"),
    "{failure:?}"
  );
  // Latched: even a write that would succeed is refused now.
  let refused = ledger
    .record_accepted(&record("op-2", LedgerStage::Accepted))
    .expect_err("latched");
  assert!(refused.0.contains("earlier write failure"), "{refused:?}");
  // A fresh handle over the same path is refused too: the latch is per ledger.
  assert!(ControlLedger::open(dir.path()).is_err());
}

/// A record the read contract would refuse is never persisted: an accepted
/// row with a path as its candidate could never be settled, which would
/// disable restores permanently after a restart.

#[test]
fn h2_corrupt_manifest_json_fails_closed() {
  let dir = TempDir::new("h2-corrupt-manifest");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-1", LedgerStage::NeedsRecovery))
    .expect("accepted");
  let conn = open_control_connection(&control_ledger_path(dir.path()), true).expect("conn");
  conn
    .execute(
      "UPDATE restore_operations SET manifest = '{not-valid-json' WHERE operation_id = 'op-1'",
      [],
    )
    .expect("corrupt manifest");
  drop(conn);
  assert!(
    matches!(
      inspect_control_ledger(dir.path()),
      ControlLedgerRead::Unusable(_)
    ),
    "corrupt manifest JSON must fail closed as Unusable"
  );
}

/// H3: 0-row `update_stage` and `record_terminal` fail closed, while an
/// idempotent repeat of the exact same terminal stage returns `Ok(false)`.
///
/// H4: retention preserves the newest succeeded row even when
/// more than `RESTORE_CONTROL_RETAINED_OPERATIONS` `Failed` rows follow it.
#[test]
fn h4_retention_preserves_newest_succeeded_past_many_failed_rows() {
  let dir = TempDir::new("h4-retain-success");
  let ledger = ControlLedger::init_new(dir.path()).expect("init");
  ledger
    .record_accepted(&record("op-success", LedgerStage::Accepted))
    .expect("accepted");
  preserve(&ledger, "op-success");
  ledger
    .update_stage("op-success", LedgerStage::Verifying, None, "t0")
    .expect("committed copy");
  ledger
    .record_terminal("op-success", LedgerStage::Succeeded, None, "t0")
    .expect("succeeded");

  for index in 0..(RESTORE_CONTROL_RETAINED_OPERATIONS + 10) {
    let id = format!("op-fail-{index}");
    ledger
      .record_accepted(&record(&id, LedgerStage::Accepted))
      .expect("accepted");
    ledger
      .record_terminal(&id, LedgerStage::Failed, Some("refused"), "t")
      .expect("failed");
  }

  let snapshot = match inspect_control_ledger(dir.path()) {
    ControlLedgerRead::Ready(snapshot) => snapshot,
    other => panic!("expected Ready snapshot: {other:?}"),
  };
  assert_eq!(
    snapshot.newest_success().map(|op| op.operation_id.as_str()),
    Some("op-success"),
    "the newest Succeeded row must survive retention pruning"
  );
}

#[test]
fn open_control_connection_readonly_preserves_both_errors_when_fallback_fails() {
  let dir = TempDir::new("both-open-errors");
  let missing = dir.path().join("does-not-exist.sqlite");
  let err = open_control_connection(&missing, false)
    .expect_err("missing ledger must fail both read-write and read-only opens");
  assert!(
    err.contains("the restore control ledger cannot be opened"),
    "primary error must be preserved: {err}"
  );
  assert!(
    err.contains("read-only fallback also failed:"),
    "fallback error must be preserved: {err}"
  );
}
