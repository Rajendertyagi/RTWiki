use super::super::super::{DbWorker, LifecycleState};
use super::helpers::*;
use crate::core::error::CoreError;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_reopen_during_the_join_settles_the_lifecycle() {
  let dir = temp_dir("abort-reopen-join");
  let worker = Arc::new(start_worker(&dir).await);
  let held = hold_job(&worker);
  held
    .entered
    .recv_timeout(Duration::from_secs(5))
    .expect("the held job is running on the worker thread");

  let reopener = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move { worker.reopen(Duration::from_secs(30)).await })
  };
  // The abort is placed deterministically: reopen first closes the running
  // worker (`Closing`) and is blocked in the join of the held job.
  wait_for_lifecycle(&worker, |state| state == LifecycleState::Closing).await;
  reopener.abort();
  assert!(reopener
    .await
    .expect_err("the reopen was aborted")
    .is_cancelled());

  held.release.send(()).expect("release the held job");
  held
    .task
    .await
    .expect("held task joins")
    .expect("held job ok");
  wait_for_lifecycle(&worker, |state| state == LifecycleState::Closed).await;

  let close = worker.close(Duration::from_secs(10)).await;
  assert!(
    close.closed,
    "a close after the aborted reopen settles: {close:?}"
  );
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen after an aborted reopen");
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the reopened worker serves");
  assert_eq!(probe, 1);
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// Aborting the outer `reopen()` future while the replacement thread is
/// still starting (`Reopening`) must not strand the state: the blocking
/// startup wait settles it as running, and the handle serves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_reopen_during_spawn_settles_the_lifecycle() {
  let dir = temp_dir("abort-reopen-spawn");
  let (logger, entered, release) = GateLogger::new();
  let worker = Arc::new(
    DbWorker::start(
      dir.join("rtwiki.sqlite"),
      dir.join("attachments"),
      logger.clone(),
    )
    .await
    .expect("worker starts"),
  );
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");

  logger.arm();
  let reopener = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move { worker.reopen(Duration::from_secs(30)).await })
  };
  // The abort is placed deterministically: the replacement thread is inside
  // startup, blocked on the logger gate, while the outer future awaits it.
  entered
    .recv_timeout(Duration::from_secs(5))
    .expect("the replacement thread reached the startup gate");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Reopening
  );
  reopener.abort();
  assert!(reopener
    .await
    .expect_err("the reopen was aborted")
    .is_cancelled());

  // Release startup: the detached blocking wait settles `Running`.
  release.send(()).expect("release the startup gate");
  wait_for_lifecycle(&worker, |state| state == LifecycleState::Running).await;

  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the worker the aborted reopen started serves");
  assert_eq!(probe, 1);
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen after the aborted spawn");
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// Aborting `DbWorker::start()` must not leak the worker thread or its file
/// lock: the detached startup finishes, drops the unused handle (which stops
/// admission), and the thread drains and closes. On Windows an open SQLite
/// connection blocks the rename, so a successful rename proves the lock is
/// gone; a clean start on the same path then succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_start_leaks_no_thread_or_file_lock() {
  let dir = temp_dir("abort-start");
  let (logger, entered, release) = GateLogger::new();
  logger.arm();
  let db_path = dir.join("rtwiki.sqlite");
  let starter = {
    let logger = logger.clone();
    let db_path = db_path.clone();
    let attachments = dir.join("attachments");
    tokio::spawn(async move { DbWorker::start(db_path, attachments, logger).await })
  };
  // The abort is placed deterministically: startup is blocked on the gate.
  entered
    .recv_timeout(Duration::from_secs(5))
    .expect("startup reached the gate");
  starter.abort();
  assert!(starter
    .await
    .expect_err("the start was aborted")
    .is_cancelled());
  release.send(()).expect("release the startup gate");

  let moved = dir.join("rtwiki.released.sqlite");
  let deadline = Instant::now() + Duration::from_secs(20);
  loop {
    match std::fs::rename(&db_path, &moved) {
      Ok(()) => {
        std::fs::rename(&moved, &db_path).expect("put the database back");
        break;
      }
      Err(err) => {
        assert!(
          Instant::now() < deadline,
          "the aborted start leaked the database file lock: {err}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
      }
    }
  }

  let worker = DbWorker::start(db_path, dir.join("attachments"), logger)
    .await
    .expect("a clean start after the abort");
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the restarted worker serves");
  assert_eq!(probe, 1);
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// `R10-C2` fence contract (G4): a privately reopened worker settles in
/// `FencedOpen` and admits nothing - `submit()` refuses with
/// `CoreError::WorkerShutdown` and `reopen()` refuses - until
/// `enable_serving()` promotes it to `Running` after the durable terminal
/// record. A `Running` worker can never be promoted a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fenced_open_worker_admits_nothing_until_enable_serving() {
  let dir = temp_dir("fenced-open");
  let worker = Arc::new(start_worker(&dir).await);
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");

  worker
    .reopen_fenced(Duration::from_secs(10))
    .await
    .expect("the fenced reopen succeeds");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::FencedOpen
  );
  assert!(
    worker.is_shutdown(),
    "a fenced-open worker reports shutdown to application callers"
  );

  // Application work is refused while the fence is up.
  let err = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect_err("a fenced-open worker refuses application work");
  assert!(matches!(err, CoreError::WorkerShutdown), "{err:?}");

  // The public reopen path refuses: a second owner of the same database
  // file can never be spawned behind the fence.
  let err = worker
    .reopen(Duration::from_millis(100))
    .await
    .expect_err("a fenced-open worker refuses reopen");
  assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
  let message = match &err {
    CoreError::WorkerNotClosed(message) => message.clone(),
    other => panic!("expected WorkerNotClosed, got {other:?}"),
  };
  assert!(
    message.contains("fenced open"),
    "the refusal names the fence: {message}"
  );

  // The durable record is written; only now may serving be enabled.
  worker
    .enable_serving()
    .expect("the durable record permits promotion");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Running
  );
  assert!(!worker.is_shutdown());
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the promoted worker serves");
  assert_eq!(probe, 1);

  // Promotion is a one-way door: a second `enable_serving()` is a contract
  // violation and is refused.
  let err = worker
    .enable_serving()
    .expect_err("a Running worker cannot be promoted twice");
  assert!(matches!(err, CoreError::WorkerShutdown), "{err:?}");

  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// `R10-C2` interruption contract: while the worker is `FencedOpen` (before
/// `enable_serving()`), `close()` runs `FencedOpen -> Closing -> Closed` and
/// never promotes to `Running`. This is the deterministic form of
/// "interruption after the durable `Failed` record but before promotion".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_from_fenced_open_never_promotes_to_running() {
  let dir = temp_dir("fenced-close");
  let worker = Arc::new(start_worker(&dir).await);
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");

  worker
    .reopen_fenced(Duration::from_secs(10))
    .await
    .expect("the fenced reopen succeeds");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::FencedOpen
  );

  // No `enable_serving()`: the fence is never lifted. Close must still
  // succeed, and the lifecycle must end at `Closed`, never `Running`.
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Closed
  );

  // A closed worker can be reopened through the public path again: the
  // fence was only ever a state of the private reopen, not a permanent
  // property of the file.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("a closed worker reopens normally");
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the reopened worker serves");
  assert_eq!(probe, 1);
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}
