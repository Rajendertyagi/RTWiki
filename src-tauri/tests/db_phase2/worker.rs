use super::*;

// (6) Contention: many concurrent submits all succeed, exact count.
#[tokio::test]
async fn concurrent_submits_all_succeed_with_exact_count() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = Arc::new(start_worker(&db_path, &attachments_dir).await);

  const TASKS: usize = 16;
  const PER_TASK: usize = 5;
  let mut handles = Vec::new();
  for task in 0..TASKS {
    let worker = Arc::clone(&worker);
    handles.push(tokio::spawn(async move {
      for i in 0..PER_TASK {
        let id = format!("page-{task}-{i}");
        worker
          .submit(move |conn| {
            conn.execute(
              "INSERT INTO pages (id, title, content) VALUES (?1, 't', '')",
              params![id],
            )?;
            Ok(())
          })
          .await
          .expect("concurrent insert must succeed");
      }
    }));
  }
  for handle in handles {
    handle.await.expect("spawned task");
  }

  let count: i64 = worker
    .submit(|conn| Ok(conn.query_row("SELECT count(*) FROM pages", [], |r| r.get::<_, i64>(0))?))
    .await
    .expect("count pages");
  assert_eq!(count, (TASKS * PER_TASK) as i64);

  let worker = Arc::try_unwrap(worker).expect("all task clones dropped");
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
}

// (7a) Shutdown checkpoints into the main file; direct reopen sees rows.
#[tokio::test]
async fn shutdown_checkpoints_rows_into_main_file() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;
  for i in 0..3 {
    insert_page(&worker, &format!("page-{i}"), "checkpointed").await;
  }
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "checkpoint busy=0: {result:?}");

  // Open the file directly (no worker): rows are in the main DB file.
  let conn = Connection::open(&db_path).expect("open main db file directly");
  let count: i64 = conn
    .query_row("SELECT count(*) FROM pages", [], |r| r.get(0))
    .expect("count in main file");
  assert_eq!(count, 3);
}

// (7b) Checkpoint busy: reported failure within deadline, not a hang.
#[tokio::test]
async fn checkpoint_busy_is_reported_within_deadline() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "held").await;

  // Second connection holds BEGIN IMMEDIATE (a write transaction), so
  // wal_checkpoint(TRUNCATE) on the worker must report busy=1 at once.
  let holder = Connection::open(&db_path).expect("open holder connection");
  holder
    .execute_batch(
      "BEGIN IMMEDIATE; INSERT INTO pages (id, title, content) VALUES ('holder', 'x', '')",
    )
    .expect("holder begins immediate write");

  let started = Instant::now();
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  let elapsed = started.elapsed();
  assert!(
    elapsed < Duration::from_secs(5),
    "busy checkpoint must not hang (took {elapsed:?})"
  );
  assert!(
    !result.ok,
    "busy checkpoint is a reported failure: {result:?}"
  );
  let detail = result.detail.clone().unwrap_or_default();
  assert!(
    detail.contains("busy"),
    "failure detail names busy: {detail}"
  );
  drop(holder);
}

// (7c) Amendment 3 — checkpoint TRUNCATE, directly on a live
// connection: after `full_save_to_main_file` succeeds, the `-wal`
// file is truncated to 0 bytes while the connection is still open.
// A PASSIVE (or no-op) checkpoint would leave the WAL non-empty, so
// the file size distinguishes TRUNCATE from PASSIVE. The existing
// worker-shutdown tests above cover the shutdown path; this one
// pins the checkpoint mode itself.
#[test]
fn checkpoint_truncate_empties_wal_while_connection_open() {
  let temp = TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("db parent")).expect("create db parent");
  let conn = Connection::open(&db_path).expect("open db");
  apply_pragmas(&conn).expect("apply pragmas");
  // Deterministic WAL growth: no automatic checkpointing interferes
  // between the inserts and the explicit TRUNCATE under test.
  conn
    .execute_batch("PRAGMA wal_autocheckpoint = 0")
    .expect("disable autocheckpoint for deterministic WAL growth");
  conn
    .execute_batch("CREATE TABLE probe (id INTEGER PRIMARY KEY, payload TEXT NOT NULL)")
    .expect("create probe table");
  let payload = "x".repeat(2048);
  for i in 0..100 {
    conn
      .execute(
        "INSERT INTO probe (id, payload) VALUES (?1, ?2)",
        params![i, payload],
      )
      .expect("insert probe row");
  }

  let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
  let before = std::fs::metadata(&wal_path)
    .expect("wal file exists before checkpoint")
    .len();
  assert!(before > 0, "WAL grew before checkpoint ({before} bytes)");

  let result = full_save_to_main_file(&conn, 3000);
  assert!(result.ok, "TRUNCATE checkpoint succeeds: {result:?}");

  let after = std::fs::metadata(&wal_path)
    .expect("wal file still exists while connection is open")
    .len();
  assert_eq!(
    after, 0,
    "TRUNCATE emptied the WAL while the connection is still open \
     (a PASSIVE checkpoint would leave it non-empty)"
  );
}

// (7d) The checkpoint restores the connection's actual prior
// busy_timeout, not the hardcoded default: the worker may be configured
// with a different value and must keep it after the bounded full save.
#[test]
fn full_save_restores_the_prior_busy_timeout() {
  let temp = TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("db parent")).expect("create db parent");
  let conn = Connection::open(&db_path).expect("open db");
  apply_pragmas(&conn).expect("apply pragmas");
  conn
    .execute_batch("PRAGMA busy_timeout = 1234")
    .expect("set a non-default prior timeout");

  let result = full_save_to_main_file(&conn, 3000);
  assert!(result.ok, "checkpoint succeeds: {result:?}");

  let after: i64 = conn
    .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
    .expect("read busy_timeout back");
  assert_eq!(after, 1234, "the prior busy_timeout is restored exactly");
}

// Jobs after shutdown begins are rejected with a typed error.
#[tokio::test]
async fn submit_after_shutdown_is_rejected_not_panic() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = Arc::new(start_worker(&db_path, &attachments_dir).await);

  worker.begin_shutdown();
  assert!(worker.is_shutdown());
  let err = worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |r| r.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect_err("submit after shutdown must be rejected");
  assert!(
    matches!(err, CoreError::WorkerShutdown),
    "typed WorkerShutdown, got: {err:?}"
  );

  let worker = Arc::try_unwrap(worker).expect("single owner remains");
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown after begin_shutdown: {result:?}");
}

// (8) Integrity: garbage and truncated copies report failure, no panic.
#[tokio::test]
async fn integrity_garbage_and_truncated_report_failure_without_panic() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);

  // Garbage file: not a database at all.
  let garbage_path = temp.join("garbage.sqlite");
  std::fs::write(
    &garbage_path,
    b"this is not a database at all, definitely not sqlite bytes",
  )
  .expect("write garbage");
  let conn = Connection::open(&garbage_path).expect("open garbage (lazy)");
  assert!(!check_integrity(&conn), "garbage file fails integrity");
  drop(conn);
  let err = DbWorker::start(garbage_path.clone(), attachments_dir.clone(), test_logger())
    .await
    .expect_err("worker startup on garbage must fail, not panic");
  assert!(
    matches!(
      err,
      CoreError::Database(_) | CoreError::IntegrityFailed(_) | CoreError::Migration(_)
    ),
    "garbage startup error is typed: {err:?}"
  );

  // Truncated copy of a valid database.
  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "truncation victim").await;
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown before truncation: {result:?}");
  let valid_bytes = std::fs::read(&db_path).expect("read valid db");
  assert!(valid_bytes.len() > 100, "valid db is non-trivial");
  let truncated_path = temp.join("truncated.sqlite");
  std::fs::write(&truncated_path, &valid_bytes[..valid_bytes.len() / 3])
    .expect("write truncated copy");
  let conn = Connection::open(&truncated_path).expect("open truncated (lazy)");
  assert!(
    !check_integrity(&conn),
    "truncated database fails integrity (error or non-ok rows)"
  );
  drop(conn);
  let err = DbWorker::start(truncated_path, attachments_dir, test_logger())
    .await
    .expect_err("worker startup on truncated db must fail, not panic");
  assert!(
    matches!(
      err,
      CoreError::Database(_) | CoreError::IntegrityFailed(_) | CoreError::Migration(_)
    ),
    "truncated startup error is typed: {err:?}"
  );
}
