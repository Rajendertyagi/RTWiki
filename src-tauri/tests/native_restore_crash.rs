//! Real subprocess hard-kill (`Child::kill` / Windows `TerminateProcess`)
//! crash tests for the native SQLite Online Backup API restore (E2 & E3).
//!
//! Uses the self-re-exec pattern (`std::env::current_exe()` + `--exact`) so no
//! extra binary target or production test hook is needed. Parent and child
//! synchronize via a ready marker file (no timing sleeps).

mod common;

use rtwiki_lib::core::config::DATABASE_FILENAME;
use rtwiki_lib::core::db::migrations::run_migrations;
use rtwiki_lib::features::backup::restore_service::{
  apply_startup_decision, inspect_control_ledger, live_generation, prove_database,
  reconcile_startup, ControlLedger, ControlLedgerRead, ExecutionPhase, GenerationState,
  LedgerStage, RestoreOperationRecord, StartupDecision,
};
use rtwiki_lib::features::settings::repo::write_generation_core;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const ENV_CHILD_DIR: &str = "RTWIKI_CRASH_CHILD_DIR";
const ENV_READY_FILE: &str = "RTWIKI_CRASH_READY_FILE";

struct ChildGuard(Option<Child>);

impl ChildGuard {
  fn kill_and_wait(&mut self) {
    if let Some(mut child) = self.0.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

impl Drop for ChildGuard {
  fn drop(&mut self) {
    self.kill_and_wait();
  }
}

fn create_migrated_db(path: &Path, attachments: &Path, generation: &str, rows: usize, title: &str) {
  std::fs::create_dir_all(attachments).expect("attachments dir");
  let mut conn = Connection::open(path).expect("open db");
  conn
    .execute_batch(
      "PRAGMA page_size = 8192;
       PRAGMA auto_vacuum = INCREMENTAL;
       PRAGMA journal_mode = WAL;
       PRAGMA synchronous = FULL;
       PRAGMA foreign_keys = ON;",
    )
    .expect("pragmas");
  run_migrations(&mut conn, attachments, common::test_logger().as_ref()).expect("migrations");
  write_generation_core(&conn, generation).expect("write generation");
  conn.execute_batch("BEGIN IMMEDIATE").expect("begin");
  for i in 0..rows {
    let id = format!("page-{i}");
    let body = format!("{title}-{}-{}", i, "x".repeat(4096));
    conn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version) \
         VALUES (?1, ?2, ?3, 'rich', NULL, ?4, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0)",
        rusqlite::params![id, title, body, i as i64],
      )
      .expect("insert page");
  }
  conn.execute_batch("COMMIT").expect("commit");
  let _: (i64, i64, i64) = conn
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
      Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .expect("checkpoint");
  conn.close().expect("close db");
}

fn spawn_child_and_wait_ready(test_name: &str, data_dir: &Path) -> ChildGuard {
  let ready = data_dir.join("crash-child.ready");
  let exe = std::env::current_exe().expect("current test exe");
  let child = Command::new(exe)
    .args(["--exact", test_name, "--nocapture"])
    .env(ENV_CHILD_DIR, data_dir)
    .env(ENV_READY_FILE, &ready)
    .spawn()
    .expect("spawn crash child");
  let mut guard = ChildGuard(Some(child));

  let deadline = Instant::now() + Duration::from_secs(15);
  while !ready.is_file() {
    if let Some(child) = guard.0.as_mut() {
      if let Some(status) = child.try_wait().expect("try_wait") {
        panic!("crash child exited before signalling ready: {status}");
      }
    }
    assert!(
      Instant::now() < deadline,
      "crash child did not signal ready within 15s"
    );
    std::thread::sleep(Duration::from_millis(10));
  }
  guard
}

/// Child helper for E2: starts a real Backup API copy (3 pages out of a large
/// source), writes the ready marker while holding the uncommitted destination
/// transaction, and parks until hard-killed by the parent.
#[test]
fn e2_child_mid_copy_kill() {
  let Ok(dir) = std::env::var(ENV_CHILD_DIR) else {
    return;
  };
  let ready = PathBuf::from(std::env::var(ENV_READY_FILE).expect("ready env"));
  let data_dir = PathBuf::from(dir);
  let live = data_dir.join(DATABASE_FILENAME);
  let source = data_dir.join("staged-source.sqlite");

  let source_conn =
    Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("source");
  let mut dest_conn =
    Connection::open_with_flags(&live, OpenFlags::SQLITE_OPEN_READ_WRITE).expect("live");
  dest_conn
    .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
    .expect("wal+full");

  let backup = Backup::new(&source_conn, &mut dest_conn).expect("backup init");
  for _ in 0..3 {
    let step = backup.step(1).expect("partial step");
    assert_ne!(step, StepResult::Done, "source must be larger than 3 pages");
  }
  assert!(
    backup.progress().remaining > 0,
    "mid-copy backup must still have uncopied pages remaining"
  );
  // Keep `backup` alive (uncommitted write transaction) while parked.
  std::fs::write(&ready, b"ready").expect("write ready");
  loop {
    std::thread::park();
  }
}

/// E2: hard-killing the process mid-Backup-API copy leaves SQLite WAL recovery
/// to roll back the partial copy cleanly; startup reconciles as unsuccessful
/// with original generation `O` and intact original rows.
#[test]
fn e2_real_subprocess_kill_mid_copy_rolls_back() {
  let temp = common::TempDir::new();
  let data_dir = temp.join("data");
  std::fs::create_dir_all(&data_dir).expect("data dir");

  let live = data_dir.join(DATABASE_FILENAME);
  let source = data_dir.join("staged-source.sqlite");
  create_migrated_db(
    &live,
    &data_dir.join("att-o"),
    "gen-original",
    2,
    "Original",
  );
  create_migrated_db(
    &source,
    &data_dir.join("att-r"),
    "gen-restored",
    80,
    "Restored",
  );

  let op_id = "22222222-2222-4222-8222-222222222222";
  let ledger = ControlLedger::init_new(&data_dir).expect("init ledger");
  let mut rec = RestoreOperationRecord::accepted(
    op_id.to_string(),
    "gen-original".to_string(),
    "gen-restored".to_string(),
    Some("rtwiki-backup-daily".to_string()),
    None,
    "2026-12-22T00:00:00.000Z",
  );
  rec.stage = LedgerStage::Restoring;
  rec.phase = ExecutionPhase::Restoring;
  // The copy only starts after the preserved identity is durable: a real
  // restoring row always carries it, and the ledger refuses one that does not.
  let preserved = data_dir.join("rtwiki.pre-restore-e2.sqlite");
  std::fs::copy(&live, &preserved).expect("preserved snapshot");
  let (size, sha256) =
    rtwiki_lib::features::backup::restore_service::file_size_and_sha256(&preserved)
      .expect("preserved identity");
  rec.preserved_filename = Some("rtwiki.pre-restore-e2.sqlite".to_string());
  rec.preserved_sha256 = Some(sha256);
  rec.preserved_size = Some(size);
  ledger.record_accepted(&rec).expect("accepted");

  let mut child = spawn_child_and_wait_ready("e2_child_mid_copy_kill", &data_dir);
  child.kill_and_wait();

  let decision = reconcile_startup(&data_dir);
  assert_eq!(
    decision,
    StartupDecision::RecordUnsuccessful {
      operation_id: op_id.to_string(),
    }
  );
  apply_startup_decision(&data_dir, &decision).expect("apply");

  assert_eq!(
    live_generation(&live),
    GenerationState::Value("gen-original".to_string())
  );
  prove_database(&live, &["gen-original"], common::test_logger().as_ref())
    .expect("original DB proves intact");

  let conn = Connection::open(&live).expect("open live");
  let count: i64 = conn
    .query_row(
      "SELECT count(*) FROM pages WHERE title = 'Original'",
      [],
      |r| r.get(0),
    )
    .expect("count original");
  assert_eq!(count, 2, "all original rows survived mid-copy hard kill");

  match inspect_control_ledger(&data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      assert_eq!(
        snapshot.find(op_id).expect("record").stage,
        LedgerStage::Failed
      );
    }
    other => panic!("expected Ready ledger, got {other:?}"),
  }
}

/// Child helper for E3: commits the full Backup API copy (writing generation
/// `R` into uncheckpointed WAL frames with `wal_autocheckpoint = 0`), does NOT
/// write terminal `Succeeded` to the ledger, writes ready, and parks until
/// hard-killed.
#[test]
fn e3_child_post_commit_kill() {
  let Ok(dir) = std::env::var(ENV_CHILD_DIR) else {
    return;
  };
  let ready = PathBuf::from(std::env::var(ENV_READY_FILE).expect("ready env"));
  let data_dir = PathBuf::from(dir);
  let live = data_dir.join(DATABASE_FILENAME);
  let source = data_dir.join("staged-source.sqlite");

  let source_conn =
    Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY).expect("source");
  let mut dest_conn =
    Connection::open_with_flags(&live, OpenFlags::SQLITE_OPEN_READ_WRITE).expect("live");
  dest_conn
    .execute_batch(
      "PRAGMA journal_mode = WAL;
       PRAGMA synchronous = FULL;
       PRAGMA wal_autocheckpoint = 0;",
    )
    .expect("wal+full+no-auto");

  {
    let backup = Backup::new(&source_conn, &mut dest_conn).expect("backup init");
    loop {
      match backup.step(64).expect("step") {
        StepResult::Done => break,
        StepResult::Busy | StepResult::Locked => std::thread::sleep(Duration::from_millis(5)),
        _ => {}
      }
    }
    // Dropping `backup` commits the destination transaction into `-wal`.
  }
  // Keep `dest_conn` open (uncheckpointed) and do not update the ledger.
  std::fs::write(&ready, b"ready").expect("write ready");
  loop {
    std::thread::park();
  }
}

/// E3: hard-killing the process after Backup API commit (with frames still in
/// `-wal` and ledger still in `Restoring`) reconciles as `RecordSuccess` via
/// WAL-safe `prove_database` and marks the ledger `Succeeded`.
#[test]
fn e3_real_subprocess_kill_post_commit_reconciles_wal() {
  let temp = common::TempDir::new();
  let data_dir = temp.join("data");
  std::fs::create_dir_all(&data_dir).expect("data dir");

  let live = data_dir.join(DATABASE_FILENAME);
  let source = data_dir.join("staged-source.sqlite");
  create_migrated_db(
    &live,
    &data_dir.join("att-o"),
    "gen-original",
    2,
    "Original",
  );
  create_migrated_db(
    &source,
    &data_dir.join("att-r"),
    "gen-restored",
    12,
    "Restored",
  );

  let op_id = "33333333-3333-4333-8333-333333333333";
  let ledger = ControlLedger::init_new(&data_dir).expect("init ledger");
  let mut rec = RestoreOperationRecord::accepted(
    op_id.to_string(),
    "gen-original".to_string(),
    "gen-restored".to_string(),
    Some("rtwiki-backup-daily".to_string()),
    None,
    "2026-12-22T00:00:00.000Z",
  );
  rec.stage = LedgerStage::Restoring;
  rec.phase = ExecutionPhase::Restoring;
  // The copy only starts after the preserved identity is durable: keep a
  // snapshot of the original and record it, exactly as the pipeline does.
  let preserved = data_dir.join("rtwiki.pre-restore-fixture.sqlite");
  std::fs::copy(&live, &preserved).expect("preserved snapshot");
  let (size, sha256) =
    rtwiki_lib::features::backup::restore_service::file_size_and_sha256(&preserved)
      .expect("preserved identity");
  rec.preserved_filename = Some("rtwiki.pre-restore-fixture.sqlite".to_string());
  rec.preserved_sha256 = Some(sha256);
  rec.preserved_size = Some(size);
  ledger.record_accepted(&rec).expect("accepted");

  let mut child = spawn_child_and_wait_ready("e3_child_post_commit_kill", &data_dir);
  child.kill_and_wait();

  let wal = data_dir.join(format!("{DATABASE_FILENAME}-wal"));
  assert!(
    wal.metadata().map(|m| m.len() > 0).unwrap_or(false),
    "post-commit hard kill must leave uncheckpointed frames in -wal"
  );

  let decision = reconcile_startup(&data_dir);
  assert_eq!(
    decision,
    StartupDecision::RecordSuccess {
      operation_id: op_id.to_string(),
    }
  );
  apply_startup_decision(&data_dir, &decision).expect("apply");

  assert_eq!(
    live_generation(&live),
    GenerationState::Value("gen-restored".to_string())
  );
  let conn = Connection::open(&live).expect("open live");
  let count: i64 = conn
    .query_row(
      "SELECT count(*) FROM pages WHERE title = 'Restored'",
      [],
      |r| r.get(0),
    )
    .expect("count restored");
  assert_eq!(
    count, 12,
    "all restored rows survived post-commit hard kill"
  );

  match inspect_control_ledger(&data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      assert_eq!(
        snapshot.find(op_id).expect("record").stage,
        LedgerStage::Succeeded
      );
    }
    other => panic!("expected Ready ledger, got {other:?}"),
  }
}
