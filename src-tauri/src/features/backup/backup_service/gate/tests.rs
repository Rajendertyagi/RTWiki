use super::*;
use rusqlite::Connection;

/// Polls a boxed future exactly once with a no-op waker: no timing, no
/// executor, so the test observes the poll itself.
fn poll_once<F: std::future::Future>(future: std::pin::Pin<&mut F>) -> std::task::Poll<F::Output> {
  let waker = std::task::Waker::noop();
  let mut cx = std::task::Context::from_waker(waker);
  future.poll(&mut cx)
}

#[tokio::test]
async fn the_gate_serialises_and_the_wait_is_bounded() {
  let gate = BackupGate::new();
  let held = gate.acquire().await;
  assert!(
    !gate.wait_idle(Duration::from_millis(20)).await,
    "a held gate is not idle"
  );
  drop(held);
  assert!(
    gate.wait_idle(Duration::from_millis(50)).await,
    "after release the wait completes"
  );
}

#[tokio::test]
async fn a_backup_cannot_acquire_the_gate_while_the_restore_lease_is_held() {
  let gate = BackupGate::new();
  let lease = gate
    .lock_after_interrupt(Duration::from_millis(50))
    .await
    .expect("a free gate is acquired");
  let mut acquire = Box::pin(gate.acquire());
  assert!(
    poll_once(acquire.as_mut()).is_pending(),
    "a backup must wait while the restore holds the lease"
  );
  drop(lease);
  let guard = acquire.await;
  drop(guard);
}

#[tokio::test]
async fn overlapping_vacuum_activities_keep_the_wait_until_both_drop() {
  let gate = BackupGate::new();
  let first = gate.vacuum_activity();
  let second = gate.vacuum_activity();
  drop(first);
  assert!(
    !gate.wait_vacuum_idle(Duration::from_millis(20)).await,
    "one vacuum is still running"
  );
  drop(second);
  assert!(
    gate.wait_vacuum_idle(Duration::from_millis(50)).await,
    "after the last vacuum ends the wait completes"
  );
}

/// A vacuum that finishes right after the waiter has registered wakes it on
/// the next poll instead of leaving it parked until the retry tick or the
/// timeout.
///
/// The waiter registers (`enable`) before it reads the counter, so the
/// `notify_waiters` in `VacuumActivity::drop` cannot fall into the gap
/// between the check and the first await. The hour-long timeout proves the
/// wake comes from the notification, not from the retry tick.
#[tokio::test]
async fn a_vacuum_completion_after_registration_wakes_the_wait() {
  let gate = BackupGate::new();
  let vacuum = gate.vacuum_activity();
  let mut wait = Box::pin(gate.wait_vacuum_idle(Duration::from_secs(3600)));
  assert!(
    poll_once(wait.as_mut()).is_pending(),
    "one vacuum is running, so the wait parks on the notify"
  );
  drop(vacuum);
  assert_eq!(
    poll_once(wait.as_mut()),
    std::task::Poll::Ready(true),
    "the completion wakes the registered waiter immediately"
  );
}

/// The interrupt is retried while the gate is held: a backup that has
/// taken the gate but not yet installed its handle is still interrupted
/// once it does, instead of the one early interrupt being lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_registered_interrupt_handle_is_still_interrupted() {
  use std::future::Future;
  use std::task::Poll;

  let gate = BackupGate::new();
  let conn = Connection::open_in_memory().expect("memory db");
  conn
    .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
    .expect("fixture");
  let handle = conn.get_interrupt_handle();
  let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
  let worker = std::thread::spawn(move || {
    let result = conn.query_row(
      "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000)
       SELECT count(*) FROM c",
      [],
      |row| row.get::<_, i64>(0),
    );
    let _ = done_tx.send(());
    result
  });

  // Stands in for a backup that holds the gate while still counting
  // attachments or opening its connection: no handle registered yet.
  let held = gate.acquire().await;

  // Poll the wait once: its first interrupt runs before the handle below
  // is registered, so only a retry can reach it.
  let mut wait = Box::pin(gate.lock_after_interrupt(Duration::from_secs(5)));
  let first = std::future::poll_fn(|cx| Poll::Ready(wait.as_mut().poll(cx))).await;
  assert!(matches!(first, Poll::Pending), "the gate is held");

  let _interrupt = gate.install_interrupt(handle);

  // Drive the wait while the statement is expected to abort: the retry loop
  // only interrupts while its future is polled, and the gate is still held,
  // so only a retried interrupt can stop the statement.
  let interrupted = tokio::time::timeout(Duration::from_secs(1), async {
    tokio::select! {
      _ = &mut done_rx => true,
      _ = &mut wait => false,
    }
  })
  .await
  .unwrap_or(false);
  if !interrupted {
    // Stop the runaway statement before joining on a failed run.
    gate.interrupt();
  }
  let worker_result = worker.join().expect("worker joins");
  assert!(
    interrupted,
    "the retried interrupt reached the late-registered handle"
  );
  match worker_result {
    Err(rusqlite::Error::SqliteFailure(code, _)) => {
      assert_eq!(code.code, rusqlite::ErrorCode::OperationInterrupted)
    }
    other => panic!("expected an interrupted statement, got {other:?}"),
  }

  drop(held);
  assert!(
    wait.await.is_some(),
    "the gate is acquired once the holder releases it"
  );
}

/// The interrupt handle really aborts the statement it belongs to: a long
/// recursive count is stopped from another thread.
#[test]
fn interrupt_aborts_a_running_statement() {
  let gate = BackupGate::new();
  let conn = Connection::open_in_memory().expect("memory db");
  conn
    .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
    .expect("fixture");
  let interrupt = gate.install_interrupt(conn.get_interrupt_handle());
  let worker = std::thread::spawn(move || {
    conn.query_row(
      "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 1000000000)
       SELECT count(*) FROM c",
      [],
      |row| row.get::<_, i64>(0),
    )
  });
  std::thread::sleep(Duration::from_millis(50));
  gate.interrupt();
  match worker.join().expect("worker joins") {
    Err(rusqlite::Error::SqliteFailure(code, _)) => {
      assert_eq!(code.code, rusqlite::ErrorCode::OperationInterrupted)
    }
    other => panic!("expected an interrupted statement, got {other:?}"),
  }
  drop(interrupt);
  assert!(gate.inner.interrupts.lock().expect("slots").is_empty());
}

/// The guard owns the registration: dropping it removes the handle.
#[test]
fn the_interrupt_guard_clears_the_handle_on_drop() {
  let gate = BackupGate::new();
  let conn = Connection::open_in_memory().expect("memory db");
  let guard = gate.install_interrupt(conn.get_interrupt_handle());
  assert_eq!(gate.inner.interrupts.lock().expect("slots").len(), 1);
  drop(guard);
  assert!(gate.inner.interrupts.lock().expect("slots").is_empty());
}

/// A panic unwinds through the guard too: the handle must not stay in the
/// process-wide gate after a failed VACUUM.
#[test]
fn the_interrupt_guard_clears_the_handle_when_unwinding() {
  let gate = BackupGate::new();
  let conn = Connection::open_in_memory().expect("memory db");
  let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let _guard = gate.install_interrupt(conn.get_interrupt_handle());
    panic!("vacuum task panics");
  }));
  assert!(unwound.is_err(), "the closure panicked");
  assert!(
    gate.inner.interrupts.lock().expect("slots").is_empty(),
    "the unwind ran the guard's drop"
  );
}

/// Group B (`R9-F6`): zero-receiver updates use `send_replace`, never `send`,
/// so an owner that completes before any waiter subscribes never leaves a
/// stale non-zero count, and a decrement between read and await still wakes.
#[tokio::test]
async fn admitted_owner_wait_loses_no_wakeup_and_uses_send_replace() {
  let gate = BackupGate::new();
  let owner = gate.try_admit_owner().expect("admitted");
  assert_eq!(gate.admitted_owners(), 1);
  drop(owner);
  // No receiver existed during drop; `wait_owners_idle` must see 0 immediately.
  assert!(gate.wait_owners_idle(Duration::ZERO).await);

  let owner = gate.try_admit_owner().expect("admitted");
  let mut wait = Box::pin(gate.wait_owners_idle(Duration::from_secs(3600)));
  assert!(poll_once(wait.as_mut()).is_pending());
  drop(owner);
  assert_eq!(
    poll_once(wait.as_mut()),
    std::task::Poll::Ready(true),
    "decrementing admitted owners wakes wait_owners_idle immediately"
  );
}

/// Group B (`R10-H3`): closing admission atomically refuses new backup owners.
#[tokio::test]
async fn close_admission_refuses_new_owners_atomically() {
  let gate = BackupGate::new();
  let existing = gate.try_admit_owner().expect("admitted before close");
  gate.close_admission();
  assert!(gate.is_closed());
  assert!(gate.try_admit_owner().is_none(), "refused after close");
  assert!(!gate.wait_owners_idle(Duration::ZERO).await);
  drop(existing);
  assert!(gate.wait_owners_idle(Duration::ZERO).await);
}
