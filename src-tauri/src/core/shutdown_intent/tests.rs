use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn actions_upgrade_monotonically_and_never_downgrade() {
  let intent = ShutdownIntent::new();
  assert!(!intent.is_requested());
  assert_eq!(intent.sequence(), 0);
  assert_eq!(intent.action(), None);

  let s1 = intent.request(ShutdownAction::StopServer);
  assert_eq!(s1.action, Some(ShutdownAction::StopServer));
  assert_eq!(s1.sequence, 1);
  assert!(!s1.exit_committed);

  // Same action is idempotent: sequence does not advance.
  let s1_repeat = intent.request(ShutdownAction::StopServer);
  assert_eq!(s1_repeat, s1);

  // Upgrade StopServer -> Quit increments sequence.
  let s2 = intent.request(ShutdownAction::Quit);
  assert_eq!(s2.action, Some(ShutdownAction::Quit));
  assert_eq!(s2.sequence, 2);

  // Lower action never downgrades and never increments sequence.
  let s2_downgrade = intent.request(ShutdownAction::StopServer);
  assert_eq!(s2_downgrade, s2);

  // Upgrade Quit -> Restart increments sequence.
  let s3 = intent.request(ShutdownAction::Restart);
  assert_eq!(s3.action, Some(ShutdownAction::Restart));
  assert_eq!(s3.sequence, 3);

  // Lower action after Restart is a no-op.
  let s3_downgrade = intent.request(ShutdownAction::Quit);
  assert_eq!(s3_downgrade, s3);
}

#[test]
fn commit_exit_action_rejects_stop_server_and_blocks_racing_upgrades() {
  let intent = ShutdownIntent::new();
  let closer_calls = Arc::new(AtomicUsize::new(0));
  let closer_count = Arc::clone(&closer_calls);
  intent.install_admission_closer(Arc::new(move || {
    closer_count.fetch_add(1, Ordering::SeqCst);
  }));

  // Cannot commit exit when nothing or only StopServer was requested.
  assert_eq!(intent.commit_exit_action(), None);
  intent.request(ShutdownAction::StopServer);
  assert_eq!(intent.commit_exit_action(), None);
  assert!(!intent.is_exit_committed());
  assert_eq!(closer_calls.load(Ordering::SeqCst), 1);

  // Upgrade to Quit and commit atomically.
  let quit_snap = intent.request(ShutdownAction::Quit);
  assert_eq!(quit_snap.sequence, 2);
  assert_eq!(closer_calls.load(Ordering::SeqCst), 2);
  assert_eq!(intent.commit_exit_action(), Some((ShutdownAction::Quit, 2)));
  assert!(intent.is_exit_committed());

  // GC-H6: racing Restart after Quit is committed must be rejected cleanly.
  let after_race = intent.request(ShutdownAction::Restart);
  assert_eq!(after_race.action, Some(ShutdownAction::Quit));
  assert_eq!(after_race.sequence, 2);
  assert!(after_race.exit_committed);
  assert_eq!(
    closer_calls.load(Ordering::SeqCst),
    2,
    "rejected post-commit upgrade must not invoke closer again"
  );
}

#[test]
fn installing_admission_closer_consumes_prior_startup_intent_immediately() {
  let intent = ShutdownIntent::new();
  let closer_calls = Arc::new(AtomicUsize::new(0));

  // Quit recorded during startup before Lifecycle installed its closer (GC-H4).
  let pre_snap = intent.request(ShutdownAction::Quit);
  assert_eq!(pre_snap.action, Some(ShutdownAction::Quit));
  assert_eq!(pre_snap.sequence, 1);

  // Installing the closer must immediately apply admission closure.
  let closer_count = Arc::clone(&closer_calls);
  let installed = intent.install_admission_closer(Arc::new(move || {
    closer_count.fetch_add(1, Ordering::SeqCst);
  }));
  assert_eq!(installed.action, Some(ShutdownAction::Quit));
  assert_eq!(installed.sequence, 1);
  assert_eq!(
    closer_calls.load(Ordering::SeqCst),
    1,
    "installing closer with pre-existing intent must close admission immediately"
  );

  // A subsequent strict upgrade also invokes the closer.
  intent.request(ShutdownAction::Restart);
  assert_eq!(closer_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn installing_admission_closer_without_prior_intent_does_not_close_early() {
  let intent = ShutdownIntent::new();
  let closer_calls = Arc::new(AtomicUsize::new(0));
  let closer_count = Arc::clone(&closer_calls);

  let snap = intent.install_admission_closer(Arc::new(move || {
    closer_count.fetch_add(1, Ordering::SeqCst);
  }));
  assert_eq!(snap.action, None);
  assert_eq!(snap.sequence, 0);
  assert_eq!(closer_calls.load(Ordering::SeqCst), 0);

  intent.request(ShutdownAction::StopServer);
  assert_eq!(closer_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wait_for_change_wakes_on_upgrade_without_losing_wakeups() {
  let intent = Arc::new(ShutdownIntent::new());
  let waiter_intent = Arc::clone(&intent);
  let waiter = tokio::spawn(async move { waiter_intent.wait_for_change(0).await });

  // Yield once so the waiter registers before request(), then trigger upgrade.
  tokio::task::yield_now().await;
  intent.request(ShutdownAction::StopServer);
  let snap = waiter.await.expect("waiter task");
  assert_eq!(snap.action, Some(ShutdownAction::StopServer));
  assert_eq!(snap.sequence, 1);

  // Already-advanced sequence returns immediately (no lost wakeup).
  let immediate = intent.wait_for_change(0).await;
  assert_eq!(immediate.sequence, 1);
}
