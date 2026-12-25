use super::*;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc as StdArc;
use std::task::{Context, Wake, Waker};
use std::time::Duration as StdDuration;

use crate::features::backup::restore_service::operation::RestoreSettlement;
use crate::features::backup::restore_service::types::RestoreOutcome;

#[derive(Clone)]
struct CountingWaker(StdArc<AtomicUsize>);

impl Wake for CountingWaker {
  fn wake(self: StdArc<Self>) {
    self.wake_by_ref();
  }
  fn wake_by_ref(self: &StdArc<Self>) {
    self.0.fetch_add(1, AtomicOrdering::SeqCst);
  }
}

fn settled_ok() -> RestoreSettlement {
  RestoreSettlement::Finished(RestoreOutcome::Ok {
    pre_restore_path: std::path::PathBuf::from("unused"),
    checkpoint_warning: None,
  })
}

fn settled_needs_recovery() -> RestoreSettlement {
  RestoreSettlement::NeedsRecovery {
    detail: "interrupted".to_string(),
  }
}

fn poll_once_is_parked<F>(futures: &mut std::pin::Pin<&mut F>, why: &str)
where
  F: Future + ?Sized,
{
  let counter = StdArc::new(AtomicUsize::new(0));
  let waker = Waker::from(StdArc::new(CountingWaker(StdArc::clone(&counter))));
  let mut cx = Context::from_waker(&waker);
  assert!(
    futures.as_mut().poll(&mut cx).is_pending(),
    "{why}: the wait completed instead of parking"
  );
  assert_eq!(
    counter.load(AtomicOrdering::SeqCst),
    0,
    "{why}: the wait woke itself while it should still be parked"
  );
}

#[tokio::test]
async fn a_blocking_guard_raises_the_count_before_spawn_and_lowers_it_on_drop() {
  let gate = RestoreGate::new();
  assert_eq!(gate.blocking_active(), 0);
  let guard = gate.begin_blocking();
  assert_eq!(gate.blocking_active(), 1);
  let body = tokio::task::spawn_blocking(move || {
    let _blocking = guard;
    1usize
  });
  let value = tokio::time::timeout(StdDuration::from_secs(10), body)
    .await
    .expect("the blocking body finished")
    .expect("the blocking body did not panic");
  assert_eq!(value, 1);
  assert_eq!(gate.blocking_active(), 0);
  tokio::time::timeout(StdDuration::from_secs(1), gate.wait_blocking_idle())
    .await
    .expect("an idle gate is idle at once");
}

/// A blocking task panic unwinds on its own blocking thread; its guard drops
/// during unwind and the count returns to zero (it never aborts the process,
/// since Cargo's release profile uses `panic = "unwind"`).
#[tokio::test]
async fn dropping_the_guard_releases_the_count_and_wakes_the_wait() {
  let gate = RestoreGate::new();
  let guard = gate.begin_blocking();
  let mut waiter = pin!(gate.wait_blocking_idle());
  poll_once_is_parked(&mut waiter, "a live guard");
  drop(guard);
  tokio::time::timeout(StdDuration::from_secs(10), waiter)
    .await
    .expect("the drop wakes the wait");
  assert_eq!(gate.blocking_active(), 0);
}

#[tokio::test]
async fn wait_blocking_idle_observes_a_decrement_that_lands_before_the_wait() {
  let gate = RestoreGate::new();
  let guard = gate.begin_blocking();
  let mut waiter = pin!(gate.wait_blocking_idle());
  poll_once_is_parked(&mut waiter, "one live guard");
  drop(guard);
  tokio::time::timeout(StdDuration::from_secs(10), waiter)
    .await
    .expect("the decrement wakes the wait");
  assert_eq!(gate.blocking_active(), 0);
}

#[tokio::test]
async fn wait_blocking_idle_parks_until_every_registered_body_is_gone() {
  let gate = RestoreGate::new();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
  let guard = gate.begin_blocking();
  let body = tokio::task::spawn_blocking(move || {
    let _blocking = guard;
    let _ = entered_tx.send(());
    let _ = release_rx.recv();
  });
  let deadline = tokio::time::Instant::now() + StdDuration::from_secs(10);
  while entered_rx.try_recv().is_err() {
    assert!(tokio::time::Instant::now() < deadline);
    tokio::task::yield_now().await;
  }
  assert_eq!(gate.blocking_active(), 1);
  let mut waiter = pin!(gate.wait_blocking_idle());
  poll_once_is_parked(&mut waiter, "a live guard parks the shutdown wait");
  release_tx.send(()).expect("release the body");
  tokio::time::timeout(StdDuration::from_secs(10), waiter)
    .await
    .expect("the wait completes once the body exits");
  tokio::time::timeout(StdDuration::from_secs(10), body)
    .await
    .expect("the body finished")
    .expect("the body did not panic");
  assert_eq!(gate.blocking_active(), 0);
}

#[tokio::test]
async fn the_handle_slot_refuses_a_live_task_and_clears_a_finished_one() {
  let gate = RestoreGate::new();
  let handle = tokio::spawn(std::future::ready(()));
  {
    let mut slot = gate
      .try_reserve_handle_slot()
      .expect("the first reservation is free");
    *slot = Some(handle);
  }
  assert!(
    gate
      .try_reserve_handle_slot()
      .expect_err("a live handle occupies the slot")
      .restore_in_progress
  );
  assert!(gate
    .join_restore_task(StdDuration::from_secs(2))
    .await
    .unwrap());
  let slot = gate
    .try_reserve_handle_slot()
    .expect("a finished and joined slot is free for registration");
  assert!(slot.is_none());
}

#[tokio::test]
async fn a_held_reservation_blocks_the_next_one_until_it_is_dropped() {
  let gate = RestoreGate::new();
  let held = gate
    .try_reserve_handle_slot()
    .expect("the first reservation succeeds");
  tokio::task::yield_now().await;
  assert!(
    gate
      .try_reserve_handle_slot()
      .expect_err("the held reservation still occupies the slot")
      .restore_in_progress
  );
  drop(held);
  assert!(gate.try_reserve_handle_slot().is_ok());
}

#[tokio::test]
async fn idle_publishing_preserves_the_last_settlement() {
  let gate = RestoreGate::new();
  let mut rx = gate.phase_rx();
  gate.publish_settled(settled_ok());
  assert!(matches!(gate.phase(), GatePhase::Settled { .. }));
  gate.publish_idle();
  match gate.phase() {
    GatePhase::Idle { last } => {
      assert!(matches!(
        last,
        Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
      ));
    }
    other => panic!("expected Idle, got {other:?}"),
  }
  // Production completion (`settle_and_release`) transitions to `Idle { last }` (`L-A1`).
  gate.settle_and_release(settled_ok());
  assert!(matches!(
    gate.phase(),
    GatePhase::Idle {
      last: Some(RestoreSettlement::Finished(RestoreOutcome::Ok { .. }))
    }
  ));
  gate.publish_idle_with(Some(settled_needs_recovery()));
  let phase = rx.borrow_and_update().clone();
  match phase {
    GatePhase::Idle { last } => {
      assert!(matches!(
        last,
        Some(RestoreSettlement::NeedsRecovery { .. })
      ));
    }
    other => panic!("expected Idle, got {other:?}"),
  }
}

#[test]
fn settling_is_not_settled() {
  assert!(!GatePhase::Settling.is_settled());
  assert!(!GatePhase::Restoring.is_settled());
  assert!(GatePhase::Settled {
    settlement: settled_ok()
  }
  .is_settled());
  assert!(GatePhase::Idle { last: None }.is_settled());
}

#[tokio::test]
async fn an_uncommitted_barrier_reopens_and_a_committed_one_never_does() {
  let gate = RestoreGate::new();
  {
    let barrier = gate
      .begin_shutdown(StdDuration::from_secs(1))
      .await
      .expect("admission closes");
    assert_eq!(gate.admission(), RestoreAdmission::Stopped);
    assert!(!barrier.is_committed());
  }
  assert_eq!(gate.admission(), RestoreAdmission::Running);

  let mut barrier = gate
    .begin_shutdown(StdDuration::from_secs(1))
    .await
    .expect("admission closes again");
  barrier.commit();
  drop(barrier);
  assert_eq!(gate.admission(), RestoreAdmission::Stopped);
}
