use super::super::super::LifecycleState;
use super::super::Transition;
use super::helpers::*;
use crate::core::error::CoreError;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_detached_close_without_its_channel_refuses_reopen() {
  let dir = temp_dir("t1");
  let worker = start_worker(&dir).await;
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Detached;
  }

  let err = worker
    .reopen(Duration::from_millis(100))
    .await
    .expect_err("a detached close without its channel must refuse");
  assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::DetachedUnconfirmed
  );

  let err = worker
    .reopen(Duration::from_millis(100))
    .await
    .expect_err("the refusal persists");
  assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");

  // Restore the real lifecycle and close the live worker.
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
  }
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// A lost join (cancelled/panicked blocking task) settles as unconfirmed,
/// never as `Closed`, and every later reopen is refused.
#[tokio::test]
async fn a_lost_join_settles_unconfirmed_and_never_reopens() {
  let dir = temp_dir("t2");
  let worker = start_worker(&dir).await;
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Reopening;
  }
  worker.core.settle_join_error();
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::DetachedUnconfirmed
  );

  let err = worker
    .reopen(Duration::from_millis(100))
    .await
    .expect_err("an unconfirmed exit must refuse a reopen");
  assert!(matches!(err, CoreError::WorkerNotClosed(_)), "{err:?}");
  let close = worker.close(Duration::from_millis(100)).await;
  assert!(
    !close.closed,
    "an unconfirmed exit is never reported closed"
  );

  // Clean up the still-live worker: stop admission and join it.
  if let Ok(mut sender) = worker.core.sender.lock() {
    let _ = sender.take();
  }
  let worker_thread = worker
    .core
    .handle
    .lock()
    .ok()
    .and_then(|mut guard| guard.take());
  if let Some((handle, _done)) = worker_thread {
    let _ = handle.join();
  }
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
  }
  let _ = std::fs::remove_dir_all(&dir);
}

/// A `Reopening` decision must leave the lifecycle in `Reopening` (only
/// `Spawn` may do that), so a concurrent caller waits instead of spawning.
#[tokio::test]
async fn a_running_state_without_a_handle_enters_reopening_before_spawn() {
  let dir = temp_dir("t3");
  let worker = start_worker(&dir).await;
  let taken = worker
    .core
    .handle
    .lock()
    .ok()
    .and_then(|mut guard| guard.take());
  assert!(taken.is_some());

  let transition = worker
    .core
    .decide_reopen(Instant::now(), Duration::from_secs(1))
    .await
    .expect("decides");
  assert!(matches!(transition, Transition::Spawn));
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Reopening
  );

  // Clean up: stop admission, join the still-running thread.
  if let Ok(mut sender) = worker.core.sender.lock() {
    let _ = sender.take();
  }
  if let Some((handle, _done)) = taken {
    let _ = handle.join();
  }
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closed;
  }
  let _ = std::fs::remove_dir_all(&dir);
}

/// Dropping `JoinSettlement` before `take_worker()` (simulating a
/// `spawn_blocking` task cancelled before starting, `F2`) must preserve the
/// full `WorkerThread` in `detached_close` and transition `Closing -> Detached`
/// so a subsequent `close()` joins the thread and confirms closure.
#[tokio::test]
async fn join_settlement_drop_before_start_preserves_worker_handle_in_detached() {
  let dir = temp_dir("t5-f2-raii");
  let worker = start_worker(&dir).await;
  // Simulate deciding a close: stop admission, take WorkerThread, enter Closing.
  if let Ok(mut sender) = worker.core.sender.lock() {
    let _ = sender.take();
  }
  let worker_thread = worker
    .core
    .handle
    .lock()
    .expect("handle")
    .take()
    .expect("live worker thread");
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closing;
  }

  // Construct JoinSettlement before spawn_blocking and drop it without running.
  {
    let _settlement =
      super::super::lifecycle::JoinSettlement::new(Arc::clone(&worker.core), worker_thread);
  }

  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Detached,
    "pre-start cancellation must restore Detached, not DetachedUnconfirmed"
  );
  assert!(
    worker
      .core
      .detached_close
      .lock()
      .expect("detached")
      .is_some(),
    "WorkerThread must remain preserved in detached_close"
  );

  // A subsequent close() joins the preserved JoinHandle and confirms closure.
  let settled = worker.close(Duration::from_secs(10)).await;
  assert!(
    settled.closed,
    "preserved WorkerThread settles cleanly: {settled:?}"
  );
  assert!(settled.full_save.ok);
  assert_eq!(
    *worker.core.lifecycle.lock().expect("lifecycle"),
    LifecycleState::Closed
  );
  let _ = std::fs::remove_dir_all(&dir);
}

/// The wait for another transition must yield, not block the runtime: on a
/// current-thread runtime the waker task can only run if `decide_reopen`
/// awaits instead of blocking on a condition variable.
#[tokio::test(flavor = "current_thread")]
async fn waiting_for_another_transition_yields_on_a_current_thread_runtime() {
  let dir = temp_dir("t4");
  let worker = Arc::new(start_worker(&dir).await);
  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Closing;
  }
  let waker = {
    let worker = worker.clone();
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(50)).await;
      let mut state = worker.core.lifecycle.lock().expect("lifecycle");
      *state = LifecycleState::Closed;
      worker.core.lifecycle_changed.notify_waiters();
    })
  };

  let started = Instant::now();
  // `decide_reopen` returns `Wait` after one wait iteration (the loop lives
  // in `reopen`), so drive it until it decides.
  let mut transition = worker
    .core
    .decide_reopen(started, Duration::from_secs(2))
    .await
    .expect("decides");
  let mut rounds = 0;
  while matches!(transition, Transition::Wait) {
    rounds += 1;
    assert!(rounds < 100, "the wait never settled");
    transition = worker
      .core
      .decide_reopen(started, Duration::from_secs(2))
      .await
      .expect("decides");
  }
  assert!(matches!(transition, Transition::Spawn));
  assert!(
    started.elapsed() < Duration::from_secs(1),
    "the wait returned when notified, not at the deadline"
  );
  waker.await.expect("the waker task ran: the wait yielded");

  {
    *worker.core.lifecycle.lock().expect("lifecycle") = LifecycleState::Running;
  }
  let close = worker.close(Duration::from_secs(10)).await;
  assert!(close.closed, "{close:?}");
  let _ = std::fs::remove_dir_all(&dir);
}

/// Aborting the outer `close()` future at the join must not strand
/// `Closing`: the blocking join task keeps running and settles it, so a
/// later close and reopen both work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_close_while_a_job_runs_settles_the_lifecycle() {
  let dir = temp_dir("abort-close");
  let worker = Arc::new(start_worker(&dir).await);
  let held = hold_job(&worker);
  held
    .entered
    .recv_timeout(Duration::from_secs(5))
    .expect("the held job is running on the worker thread");

  let closer = {
    let worker = Arc::clone(&worker);
    tokio::spawn(async move { worker.close(Duration::from_secs(30)).await })
  };
  // The abort is placed deterministically: the close owns the lifecycle
  // (`Closing`) and is blocked in the join of the still-running job.
  wait_for_lifecycle(&worker, |state| state == LifecycleState::Closing).await;
  closer.abort();
  assert!(closer
    .await
    .expect_err("the close was aborted")
    .is_cancelled());

  // Release the job: the detached join task completes and settles.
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
    "a close after the aborted one settles: {close:?}"
  );
  worker
    .reopen(Duration::from_secs(10))
    .await
    .expect("reopen after an aborted close");
  let probe = worker
    .submit(|conn| Ok(conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("the reopened worker serves");
  assert_eq!(probe, 1);
  let final_close = worker.close(Duration::from_secs(10)).await;
  assert!(final_close.closed);
  let _ = std::fs::remove_dir_all(&dir);
}
