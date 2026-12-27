use super::super::backup_io::{
  is_full, is_readonly, run_backup, BackupStepOutcome, BusyTimeoutRestore,
};
use super::super::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::file_ops::{
  MaintenanceConnection, RealRestoreFileOps,
};
use crate::features::backup::restore_service::ledger::{
  inspect_control_ledger, ControlLedgerRead, LedgerStage,
};
use crate::features::backup::restore_service::operation::JournalWorkerState;
use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags};

use super::helpers::{fixture, operation_id, RefusingMaintenanceOps, TempDir, NATIVE_TEST_LOCK};

/// E1: the normal path restores, writes R, keeps the preserved snapshot and
/// deliberately leaves the worker closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e1_a_normal_restore_commits_the_restored_generation_and_keeps_the_worker_closed() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("e1").await;
  let data_dir = dir.path().to_path_buf();
  let logger = create_console_logger();
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    data_dir.clone(),
    "rtwiki-backup-daily".to_string(),
    operation_id(),
    logger,
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  let NativeRestoreOutcome::Restored {
    preserved,
    generation,
    checkpoint_warning,
    ..
  } = outcome
  else {
    panic!("the restore must commit: {outcome:?}");
  };
  // The preserved snapshot is the verified original, not deleted, and the
  // ledger recorded its exact identity.
  assert!(preserved.is_file(), "the previous database is kept");
  let (preserved_size, preserved_sha256) =
    crate::features::backup::restore_service::file_ops::file_size_and_sha256(&preserved)
      .expect("preserved identity");
  // The live database carries R and its content.
  assert_eq!(
    live_generation(&data_dir.join(DATABASE_FILENAME)),
    GenerationState::Value(generation.clone())
  );
  let conn = Connection::open(data_dir.join(DATABASE_FILENAME)).expect("live opens");
  let title: String = conn
    .query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |row| {
      row.get(0)
    })
    .expect("the restored page");
  assert_eq!(title, "Kept");
  drop(conn);
  // The worker is never reopened after a successful restore.
  assert!(worker.is_shutdown(), "a successful restore keeps it closed");
  // The ledger has one terminal success.
  match inspect_control_ledger(&data_dir) {
    ControlLedgerRead::Ready(snapshot) => {
      assert_eq!(snapshot.operations.len(), 1);
      assert_eq!(snapshot.operations[0].stage, LedgerStage::Succeeded);
      assert_eq!(snapshot.operations[0].restored_generation, generation);
      assert_eq!(snapshot.operations[0].preserved_size, Some(preserved_size));
      assert_eq!(
        snapshot.operations[0].preserved_sha256.as_deref(),
        Some(preserved_sha256.as_str())
      );
    }
    other => panic!("{other:?}"),
  }
  assert!(
    checkpoint_warning.is_none(),
    "the post-commit checkpoint is clean here: {checkpoint_warning:?}"
  );
}

/// E10 (failure half): a maintenance connection that cannot open is an
/// ordinary failure, and the worker serves again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e10_a_refused_maintenance_connection_reopens_the_worker() {
  let _guard = NATIVE_TEST_LOCK.lock().await;
  let (dir, worker) = fixture("e10").await;
  let outcome = perform_native_restore_with(
    Arc::clone(&worker),
    dir.path().to_path_buf(),
    "rtwiki-backup-daily".to_string(),
    operation_id(),
    create_console_logger(),
    chrono::Utc::now(),
    Arc::new(RefusingMaintenanceOps),
    Duration::from_secs(30),
    Duration::from_millis(500),
  )
  .await;
  assert!(
    matches!(
      &outcome,
      NativeRestoreOutcome::Failed {
        worker_state: JournalWorkerState::Reopened,
        ..
      }
    ),
    "the worker was closed and reopened: {outcome:?}"
  );
  assert!(!worker.is_shutdown(), "the worker serves again");
  let probe = worker
    .submit(|conn| {
      Ok(conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?)
    })
    .await
    .expect("the reopened worker serves");
  assert_eq!(probe, 1);
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
}

/// E2/E4: an abandoned mid-copy backup rolls back completely - every row and
/// BLOB is the original, and nothing of the source remains.
#[test]
fn e2_an_abandoned_mid_copy_backup_rolls_back_to_the_original() {
  let dir = TempDir::new("e2");
  let live = dir.path().join("live.sqlite");
  let source = dir.path().join("source.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE payload (id INTEGER PRIMARY KEY, body BLOB);
         INSERT INTO payload (id, body) VALUES (1, x'0102');
         CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO settings (key, value) VALUES ('restore.generation', '\"generation-original\"');",
      )
      .expect("live schema");
  }
  {
    let conn = Connection::open(&source).expect("source");
    conn
      .execute_batch(
        "CREATE TABLE payload (id INTEGER PRIMARY KEY, body BLOB);
         CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO settings (key, value) VALUES ('restore.generation', '\"generation-restored\"');
         WITH RECURSIVE seq(n) AS (SELECT 2 UNION ALL SELECT n + 1 FROM seq WHERE n < 400)
         INSERT INTO payload (id, body) SELECT n, randomblob(8192) FROM seq;",
      )
      .expect("source schema");
  }
  let source_conn = Connection::open(&source).expect("source read");
  {
    let mut destination = Connection::open(&live).expect("destination");
    let backup = Backup::new(&source_conn, &mut destination).expect("backup");
    // A partial copy only.
    for _ in 0..3 {
      let _ = backup.step(1).expect("step");
    }
    // Abandon without completion: `sqlite3_backup_finish` rolls back the
    // destination transaction (a crash leaves the same rollback to SQLite's
    // recovery, which the committed spike evidence covers).
    drop(backup);
  }
  let conn = Connection::open(&live).expect("reopen");
  let rows: i64 = conn
    .query_row("SELECT count(*) FROM payload", [], |row| row.get(0))
    .expect("rows");
  assert_eq!(rows, 1, "the partial copy left nothing behind");
  let body: Vec<u8> = conn
    .query_row("SELECT body FROM payload WHERE id = 1", [], |row| {
      row.get(0)
    })
    .expect("body");
  assert_eq!(body, vec![1, 2]);
  let integrity: String = conn
    .query_row("PRAGMA integrity_check", [], |row| row.get(0))
    .expect("integrity");
  assert_eq!(integrity, "ok");
  // E4: the uncommitted restored generation was discarded; the original one
  // is still the database's identity.
  let generation: String = conn
    .query_row(
      "SELECT value FROM settings WHERE key = 'restore.generation'",
      [],
      |row| row.get(0),
    )
    .expect("generation");
  assert_eq!(generation, "\"generation-original\"");
}

/// E5: committed WAL content that is not checkpointed is captured by the
/// Backup API snapshot.
#[test]
fn e5_the_snapshot_captures_committed_wal_content() {
  let dir = TempDir::new("e5");
  let live = dir.path().join("live.sqlite");
  let snapshot = dir.path().join("snapshot.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;
         CREATE TABLE note (id INTEGER PRIMARY KEY, body TEXT);
         INSERT INTO note (id, body) VALUES (1, 'committed in the WAL');",
      )
      .expect("wal write");
    // Still in the WAL: the main file alone does not hold the row yet.
    let wal = live.with_file_name("live.sqlite-wal");
    assert!(wal.is_file() && std::fs::metadata(&wal).expect("wal").len() > 0);

    let mut destination = Connection::open(&snapshot).expect("snapshot");
    assert_eq!(
      run_backup(&conn, &mut destination, Duration::from_millis(500)).expect("snapshot"),
      BackupStepOutcome::Done
    );
    destination
      .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
      .expect("checkpoint");
  }
  let conn = Connection::open(&snapshot).expect("snapshot read");
  let body: String = conn
    .query_row("SELECT body FROM note WHERE id = 1", [], |row| row.get(0))
    .expect("the WAL row is in the snapshot");
  assert_eq!(body, "committed in the WAL");
}

/// The maintenance connection is read-write **without create**: a restore
/// can never bring a database into existence.
#[test]
fn the_maintenance_connection_never_creates_a_database() {
  let dir = TempDir::new("no-create");
  let missing = dir.path().join("missing.sqlite");
  assert!(MaintenanceConnection::open(&missing).is_err());
  assert!(!missing.exists(), "no empty database is ever created");
}

/// E7: a destination that cannot grow is a typed SQLITE_FULL, and the
/// destination transaction is abandoned.
#[test]
fn e7_a_full_destination_is_a_typed_full_outcome() {
  let dir = TempDir::new("e7");
  let live = dir.path().join("live.sqlite");
  let source = dir.path().join("source.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB); INSERT INTO t (body) VALUES (x'00');",
      )
      .expect("live schema");
  }
  {
    let conn = Connection::open(&source).expect("source");
    conn
      .execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
         WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 100)
         INSERT INTO t (body) SELECT randomblob(4096) FROM seq;",
      )
      .expect("source schema");
  }
  let source_conn = Connection::open(&source).expect("source read");
  let mut destination = Connection::open(&live).expect("destination");
  let pages: i64 = destination
    .query_row("PRAGMA page_count", [], |row| row.get(0))
    .expect("pages");
  destination
    .pragma_update(None, "max_page_count", pages)
    .expect("cap growth");
  let err = run_backup(&source_conn, &mut destination, Duration::from_millis(100))
    .expect_err("the copy cannot grow");
  assert!(is_full(&err), "expected SQLITE_FULL: {err:?}");
  // The destination was rolled back to its one row.
  let rows: i64 = destination
    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
    .expect("rows");
  assert_eq!(rows, 1);
}

/// E8: a held write lock makes the copy BUSY; the retry is bounded and the
/// destination is unchanged.
#[test]
fn e8_busy_is_retried_only_within_the_budget() {
  let dir = TempDir::new("e8");
  let live = dir.path().join("live.sqlite");
  let source = dir.path().join("source.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
         INSERT INTO t (body) VALUES (x'00');",
      )
      .expect("live schema");
  }
  {
    let conn = Connection::open(&source).expect("source");
    conn
      .execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
         WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 50)
         INSERT INTO t (body) SELECT randomblob(2048) FROM seq;",
      )
      .expect("source schema");
  }
  let blocker = Connection::open(&live).expect("blocker");
  blocker
    .execute_batch("BEGIN IMMEDIATE")
    .expect("hold the write lock");
  let source_conn = Connection::open(&source).expect("source read");
  let mut destination = Connection::open(&live).expect("destination");
  // SQLite's busy timeout would retry internally; this test wants the
  // bounded step loop, so the handler is effectively off.
  destination
    .busy_timeout(Duration::from_millis(1))
    .expect("short busy timeout");
  let started = std::time::Instant::now();
  let outcome = run_backup(&source_conn, &mut destination, Duration::from_millis(150))
    .expect("busy is not an error");
  assert_eq!(outcome, BackupStepOutcome::BusyExhausted);
  // F5: the stepped timeout is restored on the exhausted path as well.
  assert_eq!(
    crate::core::db::pragmas::read_pragma(&destination, "busy_timeout"),
    Some(1),
    "the destination keeps its previous busy timeout"
  );
  assert!(
    started.elapsed() < Duration::from_secs(5),
    "the retry is bounded, not a hang: {:?}",
    started.elapsed()
  );
  blocker.execute_batch("ROLLBACK").expect("release");
  let rows: i64 = destination
    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
    .expect("rows");
  assert_eq!(rows, 1, "the destination is unchanged");
}

/// F5: the busy-timeout guard restores the previous value on every exit -
/// an early `?` return included, not only the success path.
#[test]
fn f5_the_busy_timeout_guard_restores_on_early_return() {
  use crate::core::db::pragmas::read_pragma;

  let mut conn = Connection::open_in_memory().expect("memory");
  conn
    .busy_timeout(Duration::from_millis(4321))
    .expect("previous timeout");
  let early: rusqlite::Result<()> = (|| {
    let restore = BusyTimeoutRestore::new(&mut conn);
    restore.busy_timeout(Duration::from_millis(7))?;
    assert_eq!(read_pragma(&restore, "busy_timeout"), Some(7));
    // The failure a `?` would return after the timeout was stepped.
    Err(rusqlite::Error::InvalidQuery)
  })();
  assert!(early.is_err());
  assert_eq!(
    read_pragma(&conn, "busy_timeout"),
    Some(4321),
    "the previous timeout is restored after an early return"
  );
}

/// E9: a read-only destination is a typed refusal, nothing written.
#[test]
fn e9_a_read_only_destination_is_refused() {
  let dir = TempDir::new("e9");
  let live = dir.path().join("live.sqlite");
  let source = dir.path().join("source.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);")
      .expect("live schema");
  }
  {
    let conn = Connection::open(&source).expect("source");
    conn
      .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1),(2),(3);")
      .expect("source schema");
  }
  let source_conn = Connection::open(&source).expect("source read");
  let mut destination = Connection::open_with_flags(&live, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .expect("read-only destination");
  match run_backup(&source_conn, &mut destination, Duration::from_millis(50)) {
    Err(err) => assert!(is_readonly(&err), "expected SQLITE_READONLY: {err:?}"),
    Ok(outcome) => panic!("a read-only destination cannot be written: {outcome:?}"),
  }
  drop(destination);
  let conn = Connection::open(&live).expect("verify");
  let rows: i64 = conn
    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
    .expect("rows");
  assert_eq!(rows, 1, "nothing was written");
}

/// E13: a reader keeps the post-commit checkpoint busy; the restore is
/// still committed (restored-with-warning), and the journal is committed.
#[test]
fn e13_a_busy_checkpoint_after_commit_does_not_undo_the_commit() {
  let dir = TempDir::new("e13");
  let live = dir.path().join("live.sqlite");
  {
    let conn = Connection::open(&live).expect("live");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);
         INSERT INTO t (body) VALUES (x'0102');",
      )
      .expect("schema");
  }
  // An old reader keeps a snapshot open, so TRUNCATE cannot run.
  let reader = Connection::open(&live).expect("reader");
  reader
    .execute_batch("BEGIN; SELECT count(*) FROM t;")
    .expect("open read transaction");
  let maintenance = MaintenanceConnection::open(&live).expect("maintenance");
  // Commit a change that leaves frames in the WAL.
  maintenance
    .connection()
    .execute_batch("INSERT INTO t (body) VALUES (x'0304')")
    .expect("committed write");
  let (busy, _, _) = maintenance.checkpoint_truncate().expect("checkpoint runs");
  assert_ne!(busy, 0, "the reader keeps the checkpoint busy");
  // The committed data is still there and the commit is not undone.
  let rows: i64 = maintenance
    .connection()
    .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
    .expect("rows");
  assert_eq!(rows, 2);
  maintenance.close().expect("close");
  reader.execute_batch("ROLLBACK").expect("release reader");
}

#[test]
fn apply_and_verify_connection_pragmas_sets_all_three_without_touching_journal_mode() {
  let conn = rusqlite::Connection::open_in_memory().expect("in-memory db");
  let before_mode: String = conn
    .query_row("PRAGMA journal_mode", [], |row| row.get(0))
    .expect("journal_mode before");
  crate::core::db::pragmas::apply_and_verify_connection_pragmas(&conn, "test connection")
    .expect("connection pragmas should apply and verify");
  let after_mode: String = conn
    .query_row("PRAGMA journal_mode", [], |row| row.get(0))
    .expect("journal_mode after");
  assert_eq!(before_mode, after_mode);
  assert!(crate::core::db::pragmas::readback_mismatches(&conn).is_empty());
}

#[test]
fn validate_staged_backup_file_rejects_same_size_tampering_and_returns_page_size() {
  use crate::features::backup::restore_service::file_ops::file_size_and_sha256;
  use crate::features::backup::validation::validate_staged_backup_file;

  let dir = TempDir::new("staged-tamper");
  let log = crate::core::logging::create_console_logger();
  let db = dir.path().join("staged.sqlite");
  {
    let mut conn = rusqlite::Connection::open(&db).expect("open db");
    crate::core::db::migrations::run_migrations(&mut conn, log.as_ref()).expect("migrate");
  }
  let (size, sha256) = file_size_and_sha256(&db).expect("hash");

  // Unmodified candidate passes and reports its real page_size.
  let page_size = validate_staged_backup_file(&db, size, &sha256, log.as_ref())
    .expect("valid staged candidate should pass");
  assert!(page_size > 0);

  // Flip one byte in place (exact same byte size): SHA-256 must catch it.
  let mut bytes = std::fs::read(&db).expect("read bytes");
  let last = bytes.len() - 1;
  bytes[last] ^= 0x01;
  assert_eq!(bytes.len() as u64, size);
  std::fs::write(&db, &bytes).expect("write tampered");

  let err = validate_staged_backup_file(&db, size, &sha256, log.as_ref())
    .expect_err("same-size tampered candidate must be refused");
  assert!(
    err.contains("changed after it was staged"),
    "expected identity mismatch error, got: {err}"
  );
}

#[test]
fn run_backup_restores_previous_busy_timeout_on_success_and_error() {
  use super::super::backup_io::run_backup;
  use crate::core::db::pragmas::read_pragma;

  let source = rusqlite::Connection::open_in_memory().expect("source");
  source
    .execute_batch(
      "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t (v) VALUES ('ok');",
    )
    .expect("seed source");
  let mut dest = rusqlite::Connection::open_in_memory().expect("dest");
  dest
    .busy_timeout(Duration::from_millis(1234))
    .expect("set sentinel busy_timeout");

  let outcome = run_backup(&source, &mut dest, Duration::from_millis(50)).expect("backup");
  assert_eq!(outcome, super::super::backup_io::BackupStepOutcome::Done);
  assert_eq!(
    read_pragma(&dest, "busy_timeout"),
    Some(1234),
    "previous busy_timeout must be restored after run_backup succeeds"
  );

  // Error path: SQLite Online Backup fails with SQLITE_READONLY when the
  // destination is in WAL mode with a different page_size than the source.
  let dir = TempDir::new("backup-timeout-err");
  let src_path = dir.path().join("src-4k.sqlite");
  let dst_path = dir.path().join("dst-8k.sqlite");
  let src_file = rusqlite::Connection::open(&src_path).expect("open src");
  src_file
    .execute_batch("PRAGMA page_size = 4096; CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);")
    .expect("seed src");
  let mut dst_file = rusqlite::Connection::open(&dst_path).expect("open dst");
  dst_file
    .execute_batch(
      "PRAGMA page_size = 8192; PRAGMA journal_mode = WAL; CREATE TABLE t (x INTEGER);",
    )
    .expect("seed dst");
  dst_file
    .busy_timeout(Duration::from_millis(1234))
    .expect("set sentinel busy_timeout on dst");

  assert!(
    run_backup(&src_file, &mut dst_file, Duration::from_millis(50)).is_err(),
    "mismatched WAL page_size must fail run_backup"
  );
  assert_eq!(
    read_pragma(&dst_file, "busy_timeout"),
    Some(1234),
    "previous busy_timeout must be restored after run_backup fails"
  );
}
