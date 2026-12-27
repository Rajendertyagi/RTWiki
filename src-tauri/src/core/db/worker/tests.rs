use super::*;
use crate::core::error::{CoreError, Result};
use crate::core::logging::create_console_logger;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn temp_root(label: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-worker-test-{label}-{}",
    uuid::Uuid::new_v4()
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("create temp root");
  dir
}

async fn start_worker(dir: &std::path::Path) -> DbWorker {
  DbWorker::start(dir.join("rtwiki.sqlite"), create_console_logger())
    .await
    .expect("worker starts")
}

#[tokio::test]
async fn panicking_job_is_contained_and_rolled_back() {
  let dir = temp_root("panic");
  let worker = start_worker(&dir).await;

  // A job that opens a transaction, does work, then panics.
  let outcome = worker
    .submit(|conn| -> Result<()> {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      conn.execute_batch("CREATE TABLE panic_probe (id INTEGER)")?;
      panic!("boom");
    })
    .await;
  assert!(
    outcome.is_err(),
    "the panicking job never answers; the caller sees a shutdown, not a crash"
  );

  // The open transaction was rolled back and the worker still serves.
  let (autocommit, probe_table) = worker
    .submit(|conn| {
      let probe_table: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'panic_probe'",
        [],
        |row| row.get(0),
      )?;
      Ok((conn.is_autocommit(), probe_table))
    })
    .await
    .expect("next job succeeds");
  assert!(autocommit, "the panicked job's transaction was rolled back");
  assert_eq!(probe_table, 0, "rolled-back work left nothing behind");

  worker
    .submit(|conn| {
      conn.execute_batch("CREATE TABLE after_panic (id INTEGER)")?;
      Ok(true)
    })
    .await
    .expect("worker keeps serving after a panic");

  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn reopen_refuses_when_close_times_out() {
  let dir = temp_root("reopen");
  let worker = Arc::new(start_worker(&dir).await);

  // Hold the connection in a job until the test releases it, so the
  // bounded close cannot finish while we probe.
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let busy = {
    let worker = worker.clone();
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  // Let the job reach the worker thread.
  tokio::time::sleep(Duration::from_millis(100)).await;

  let first = worker
    .reopen(Duration::from_millis(10))
    .await
    .expect_err("a timed-out close must refuse the reopen");
  assert!(
    matches!(first, CoreError::WorkerNotClosed(_)),
    "unexpected error: {first:?}"
  );

  // The first close detached the old thread, which still owns the
  // connection: a second immediate reopen must also be refused instead of
  // spawning a replacement over the same database file.
  let second = worker
    .reopen(Duration::from_millis(10))
    .await
    .expect_err("a still-running detached close must refuse the reopen");
  assert!(
    matches!(second, CoreError::WorkerNotClosed(_)),
    "unexpected error: {second:?}"
  );

  // A plain close must not report the handle closed while that thread runs.
  let probe = worker.close(Duration::from_millis(10)).await;
  assert!(
    !probe.closed,
    "a detached close still running is not reported closed"
  );

  // Release the job: the detached thread drains, checkpoints and closes.
  release_tx.send(()).expect("release the held job");
  let _ = busy.await;

  // The detached close has now reported; the reopen may spawn a new owner.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen succeeds once the old worker closed");
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// A submit that loses the race with a close must be refused with the
/// typed shutdown error, not queued behind the closing worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submit_during_a_close_is_refused_with_the_typed_shutdown_error() {
  let dir = temp_root("closing");
  let worker = Arc::new(start_worker(&dir).await);

  // Hold the worker in one job so the close below cannot finish.
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let held = {
    let worker = worker.clone();
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  tokio::time::sleep(Duration::from_millis(100)).await;

  let closer = {
    let worker = worker.clone();
    tokio::spawn(async move { worker.close(Duration::from_secs(10)).await })
  };
  // Wait until the close owns the lifecycle (state Closing), deterministically.
  let deadline = Instant::now() + Duration::from_secs(5);
  while !worker.is_shutdown() {
    assert!(Instant::now() < deadline, "the close never began");
    tokio::time::sleep(Duration::from_millis(10)).await;
  }
  let refused = worker.submit(|_| Ok(())).await;
  assert!(
    matches!(refused, Err(CoreError::WorkerShutdown)),
    "submit during Closing must be the typed shutdown error: {refused:?}"
  );

  release_tx.send(()).expect("release the held job");
  held.await.expect("held task joins").expect("held job ok");
  let close = closer.await.expect("close task joins");
  assert!(close.closed, "the close settles: {close:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// Two threads race close and reopen: the lifecycle serialises them, so the
/// handle ends in exactly one consistent state - a serving worker or a
/// closed one, never both and never a second live owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_close_and_reopen_never_leaves_a_second_live_worker() {
  let dir = temp_root("race");
  let worker = Arc::new(start_worker(&dir).await);

  for round in 0..5 {
    let closer = {
      let worker = worker.clone();
      tokio::spawn(async move { worker.close(Duration::from_secs(10)).await })
    };
    let reopener = {
      let worker = worker.clone();
      tokio::spawn(async move { worker.reopen(Duration::from_secs(10)).await })
    };
    let close_result = closer.await.expect("close task joins");
    let reopen_result = reopener.await.expect("reopen task joins");
    assert!(
      close_result.closed,
      "round {round}: the racing close settles: {close_result:?}"
    );

    // Exactly one of the two consistent outcomes: the reopen won the last
    // transition (one serving worker) or it was refused and the handle is
    // closed (no serving worker). Never a handle that serves while a close
    // is still joining an older worker.
    match reopen_result {
      Ok(()) => {
        // Reopen finished first, but the racing close may legitimately have
        // closed the new worker afterwards: the probe either serves (1) or
        // observes a shut-down worker. No other error is acceptable.
        match worker
          .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
          .await
        {
          Ok(value) => assert_eq!(value, 1, "round {round}"),
          Err(err) => assert!(
            matches!(err, CoreError::WorkerShutdown),
            "round {round}: unexpected probe error: {err:?}"
          ),
        }
      }
      Err(err) => {
        assert!(
          matches!(err, CoreError::WorkerNotClosed(_)),
          "round {round}: unexpected reopen error: {err:?}"
        );
        assert!(
          matches!(
            worker.submit(|_| Ok(())).await,
            Err(CoreError::WorkerShutdown)
          ),
          "round {round}: a refused reopen leaves no submit path"
        );
      }
    }

    let final_close = worker.close(Duration::from_secs(10)).await;
    assert!(
      final_close.closed,
      "round {round}: the final close settles: {final_close:?}"
    );
    assert!(
      matches!(
        worker.submit(|_| Ok(())).await,
        Err(CoreError::WorkerShutdown)
      ),
      "round {round}: nothing is accepted after the final close"
    );
  }

  // No second worker outlives the races: on Windows an open SQLite
  // connection keeps the database file undeletable, so a successful rename
  // proves the single owner released every handle.
  let database = dir.join("rtwiki.sqlite");
  let moved = dir.join("rtwiki.released.sqlite");
  std::fs::rename(&database, &moved)
    .expect("no worker may still hold the database file open after the final close");
  let _ = std::fs::remove_dir_all(&dir);
}

/// Two callers settling the same detached close: the one that takes the
/// completion channel must claim the lifecycle (`Closing`), so the other
/// waits instead of concluding the channel was lost and bricking the handle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_callers_settling_a_detached_close_do_not_brick_the_handle() {
  let dir = temp_root("detached-race");
  let worker = Arc::new(start_worker(&dir).await);

  // Create a real detached close: hold the worker in a job past a tiny deadline.
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let held = {
    let worker = worker.clone();
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  tokio::time::sleep(Duration::from_millis(100)).await;
  let first = worker.close(Duration::from_millis(10)).await;
  assert!(!first.closed, "the held job outlives the deadline");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Detached
  );

  let closer = {
    let worker = worker.clone();
    tokio::spawn(async move { worker.close(Duration::from_millis(50)).await })
  };
  let reopener = {
    let worker = worker.clone();
    tokio::spawn(async move { worker.reopen(Duration::from_millis(50)).await })
  };
  release_tx.send(()).expect("release the held job");
  let _ = held.await.expect("held task joins");
  let _ = closer.await.expect("closer joins");
  let _ = reopener.await.expect("reopener joins");

  // Neither caller may have concluded the channel was lost: a later reopen works.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("the handle is not bricked by a concurrent settlement");
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// A cancelled startup wait (runtime shutdown) must not strand the
/// lifecycle in `Reopening`: the slot is settled as detached, so a later
/// close still waits for the worker thread instead of being blocked
/// forever. This reproduces the exact state `spawn_and_wait_async` leaves
/// when its `spawn_blocking` join fails, then drives the settle directly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_startup_wait_settles_the_lifecycle_instead_of_stranding_it() {
  let dir = temp_root("cancelled");
  let worker = start_worker(&dir).await;
  {
    let mut state = worker.core.lifecycle.lock().expect("lifecycle");
    assert_eq!(*state, LifecycleState::Running);
    // The state a reopen owns while its startup wait is in flight.
    *state = LifecycleState::Reopening;
  }

  worker.core.settle_cancelled_spawn();

  {
    let state = worker.core.lifecycle.lock().expect("lifecycle");
    assert_eq!(
      *state,
      LifecycleState::Detached,
      "a live worker is detached, never stranded in Reopening"
    );
  }

  // The completion channel was kept: the close waits for the detached
  // thread and reports it closed (a later close/reopen is not blocked).
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "the detached worker settles: {close:?}");

  // The handle serves again afterwards.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen after the settle");
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the reopened worker serves");
  assert_eq!(probe, 1);
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);

  // With no worker left in the slot, the same settle records Closed.
  {
    let mut state = worker.core.lifecycle.lock().expect("lifecycle");
    assert_eq!(*state, LifecycleState::Closed);
    *state = LifecycleState::Reopening;
  }
  worker.core.settle_cancelled_spawn();
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Closed
  );

  let _ = std::fs::remove_dir_all(&dir);
}

/// `wait_for_lifecycle_change` registers its notification interest before
/// reading `core.lifecycle`, so it observes both an already-satisfied state
/// and a concurrent transition with zero polling delay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_lifecycle_change_observes_immediate_and_concurrent_transitions() {
  let dir = temp_root("lifecycle-wait");
  let worker = Arc::new(start_worker(&dir).await);

  // Already Running -> returns true immediately.
  assert!(
    worker
      .wait_for_lifecycle_change(Duration::from_millis(50), |state| {
        state == LifecycleState::Running
      })
      .await
  );

  // Not Closed yet -> times out cleanly.
  assert!(
    !worker
      .wait_for_lifecycle_change(Duration::from_millis(20), |state| {
        state == LifecycleState::Closed
      })
      .await
  );

  // Concurrent close -> waiter wakes as soon as lifecycle transitions to Closed.
  let waiter = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move {
      worker
        .wait_for_lifecycle_change(Duration::from_secs(5), |state| {
          state == LifecycleState::Closed
        })
        .await
    })
  };
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed);
  assert!(waiter.await.expect("waiter joins"));

  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn join_bounded_times_out_without_polling() {
  let (done_tx, done_rx) = std::sync::mpsc::channel();
  let handle = std::thread::spawn(move || {
    std::thread::sleep(Duration::from_millis(300));
    let result = FullSaveResult::success();
    let _ = done_tx.send(result.clone());
    result
  });
  let started = std::time::Instant::now();
  let (close, detached) = super::thread::join_bounded(handle, done_rx, Duration::from_millis(10));
  assert!(!close.closed);
  assert!(
    started.elapsed() < Duration::from_millis(200),
    "join_bounded returned at the deadline, not after the worker finished"
  );
  // Both the JoinHandle and completion channel survive the timeout (`F2`),
  // so a subsequent join confirms termination instead of losing the handle.
  let (retained_handle, retained_done) = detached.expect("WorkerThread is kept on timeout");
  let (settled, still_detached) =
    super::thread::join_bounded(retained_handle, retained_done, Duration::from_secs(5));
  assert!(settled.closed, "retained JoinHandle settles cleanly");
  assert!(settled.full_save.ok);
  assert!(still_detached.is_none());
}

/// `F2`: a panic occurring *after* the worker thread already sent a successful
/// `FullSaveResult` over `done_tx` must still be classified from the actual
/// `JoinHandle::join()` result as a failed close (`full_save.ok == false`).
#[test]
fn join_bounded_classifies_panic_after_checkpoint_completion_as_failure() {
  let (done_tx, done_rx) = std::sync::mpsc::channel();
  let handle = std::thread::spawn(move || -> FullSaveResult {
    let _ = done_tx.send(FullSaveResult::success());
    panic!("post-checkpoint teardown boom");
  });
  let (close, detached) = super::thread::join_bounded(handle, done_rx, Duration::from_secs(5));
  assert!(close.closed, "thread exited and was joined");
  assert!(
    !close.full_save.ok,
    "panic after checkpoint completion must not report a clean full save"
  );
  assert!(
    close
      .full_save
      .detail
      .as_deref()
      .is_some_and(|d| d.contains("post-checkpoint teardown boom")),
    "panic detail must be preserved: {:?}",
    close.full_save.detail
  );
  assert!(detached.is_none());
}

/// `GC-H1`: a detached worker thread signals `wait_for_detached_exit` via its
/// `WorkerExitNotify` drop guard as soon as the thread unwinds and drops the
/// SQLite connection, with zero polling delay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_worker_exit_wakes_waiter_immediately_and_settles_close() {
  let dir = temp_root("detached-wake");
  let worker = Arc::new(start_worker(&dir).await);

  let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let held = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move {
      worker
        .submit(move |conn| {
          let _ = entered_tx.send(());
          let _ = release_rx.recv();
          conn.execute_batch("SELECT 1")?;
          Ok(())
        })
        .await
    })
  };
  entered_rx
    .recv_timeout(Duration::from_secs(5))
    .expect("held job entered worker thread");

  let first = worker.close(Duration::from_millis(10)).await;
  assert!(!first.closed, "held job outlives bounded close");
  assert_eq!(
    *worker
      .core
      .lifecycle
      .lock()
      .unwrap_or_else(|p| p.into_inner()),
    LifecycleState::Detached
  );

  // Register detached-exit waiter BEFORE releasing the held job.
  let waiter = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move { worker.wait_for_detached_exit(Duration::from_secs(5)).await })
  };

  release_tx.send(()).expect("release held job");
  held.await.expect("held task joins").expect("held job ok");

  assert_eq!(
    waiter.await.expect("waiter joins"),
    super::DetachedWait::ReadyToJoin,
    "detached worker drop guard must wake wait_for_detached_exit as ReadyToJoin"
  );

  let settled = worker.close(Duration::from_secs(5)).await;
  assert!(settled.closed, "detached worker settles cleanly");
  assert!(settled.full_save.ok, "settled close preserves full_save.ok");
  assert_eq!(worker.last_close(), Some(settled));

  let _ = std::fs::remove_dir_all(&dir);
}

/// `GC-H5`: already-closed `close()` returns the recorded `last_close`
/// (including degraded checkpoint results), clears `last_close` on `reopen()`,
/// and never fabricates `FullSaveResult::success()` when no close was recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_close_preserves_degraded_outcome_and_never_fabricates_success() {
  let dir = temp_root("last-close");
  let worker = start_worker(&dir).await;
  assert_eq!(worker.last_close(), None);

  let closed = worker.close(Duration::from_secs(10)).await;
  assert!(closed.closed && closed.full_save.ok);
  assert_eq!(worker.last_close(), Some(closed.clone()));

  // Record a degraded close result and verify a repeat close() preserves it.
  let degraded = CloseResult {
    closed: true,
    full_save: FullSaveResult::failure("simulated checkpoint failure".to_string()),
  };
  worker.core.record_last_close(degraded.clone());
  assert_eq!(worker.close(Duration::from_secs(1)).await, degraded);

  // If no close result is recorded while Closed, close() must NOT fabricate success.
  worker.core.clear_last_close();
  let unrecorded = worker.close(Duration::from_secs(1)).await;
  assert!(unrecorded.closed);
  assert!(
    !unrecorded.full_save.ok,
    "unrecorded close must report full_save.ok = false, never fabricated success"
  );

  // Reopen clears last_close so stale outcomes never leak into the next epoch.
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen succeeds");
  assert_eq!(worker.last_close(), None);

  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed && final_close.full_save.ok);
  let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn detached_unconfirmed_reports_unconfirmed_and_parks_on_lifecycle_wait() {
  let dir = temp_root("detached-unconfirmed-park");
  let worker = start_worker(&dir).await;

  {
    let mut state = worker
      .core
      .lifecycle
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    *state = LifecycleState::DetachedUnconfirmed;
  }

  assert_eq!(
    worker
      .wait_for_detached_exit(Duration::from_millis(60))
      .await,
    super::DetachedWait::Unconfirmed,
    "DetachedUnconfirmed must be reported explicitly so callers never spin or authorize exit"
  );

  // Parking on wait_for_lifecycle_change waits until timeout without spinning.
  let started = std::time::Instant::now();
  let changed = worker
    .wait_for_lifecycle_change(Duration::from_millis(60), |state| {
      state != LifecycleState::DetachedUnconfirmed
    })
    .await;
  assert!(!changed);
  assert!(
    started.elapsed() >= Duration::from_millis(40),
    "wait_for_lifecycle_change must park instead of spinning: {:?}",
    started.elapsed()
  );

  // Restore state to Running so the worker thread shuts down cleanly.
  {
    let mut state = worker
      .core
      .lifecycle
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner);
    *state = LifecycleState::Running;
  }
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}

/// A12: `DbWorker::start_after_startup_admission` must still re-verify
/// admission on the opened handle before running `apply_pragmas()` or
/// `run_migrations()`, refusing a legacy database swapped into place.
#[tokio::test]
async fn pre_admitted_worker_rejects_swapped_legacy_database() {
  let dir = temp_root("a12-swapped-legacy");
  std::fs::create_dir_all(&dir).expect("mkdir");
  let db_path = dir.join("rtwiki.sqlite");
  {
    let conn = rusqlite::Connection::open(&db_path).expect("create legacy db");
    conn
      .execute_batch(
        "CREATE TABLE _migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);\n\
         INSERT INTO _migrations (name) VALUES ('001_create_pages');",
      )
      .expect("seed legacy");
  }

  let err =
    DbWorker::start_after_startup_admission(db_path, Arc::new(crate::core::logging::NullLogger))
      .await
      .expect_err("start_after_startup_admission must refuse a swapped legacy DB");
  assert!(
    err.to_string().contains("001_create_pages") || err.to_string().contains("incompatible"),
    "expected migration incompatibility error, got {err}"
  );
  let _ = std::fs::remove_dir_all(&dir);
}
