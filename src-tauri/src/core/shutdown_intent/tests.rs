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
  assert_eq!(
    intent.commit_exit_action(),
    Some(CommittedExit {
      action: ShutdownAction::Quit,
      sequence: 2,
      exit_code: 0,
    })
  );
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

/// `F1`: fatal quit overrides an uncommitted `Restart`, blocks any racing
/// `Restart` thereafter, and commits exit code `1` atomically.
#[test]
fn fatal_quit_overrides_uncommitted_restart_and_blocks_subsequent_restart() {
  let intent = ShutdownIntent::new();
  let closer_calls = Arc::new(AtomicUsize::new(0));
  let closer_count = Arc::clone(&closer_calls);
  intent.install_admission_closer(Arc::new(move || {
    closer_count.fetch_add(1, Ordering::SeqCst);
  }));

  let restart = intent.request(ShutdownAction::Restart);
  assert_eq!(restart.action, Some(ShutdownAction::Restart));
  assert_eq!(restart.sequence, 1);
  assert!(!restart.fatal);

  let (fatal_snap, dialog_tx) = intent.request_fatal_quit_with_dialog();
  assert_eq!(fatal_snap.action, Some(ShutdownAction::Quit));
  assert!(fatal_snap.fatal);
  assert_eq!(fatal_snap.sequence, 2);
  assert!(dialog_tx.is_some());
  assert_eq!(closer_calls.load(Ordering::SeqCst), 2);

  // Racing Restart must never override an active fatal quit.
  let blocked_restart = intent.request(ShutdownAction::Restart);
  assert_eq!(blocked_restart.action, Some(ShutdownAction::Quit));
  assert!(blocked_restart.fatal);
  assert_eq!(blocked_restart.sequence, 2);

  assert_eq!(
    intent.commit_exit_action(),
    Some(CommittedExit {
      action: ShutdownAction::Quit,
      sequence: 2,
      exit_code: 1,
    })
  );
}

/// `F1`: fatal dialog registration is idempotent and cannot be claimed once
/// exit has already been committed.
#[tokio::test]
async fn fatal_dialog_registration_is_idempotent_and_blocked_after_exit_commit() {
  let intent = ShutdownIntent::new();
  let (first_snap, first_tx) = intent.request_fatal_quit_with_dialog();
  assert!(first_snap.fatal);
  let first_tx = first_tx.expect("first fatal call claims dialog");

  let (second_snap, second_tx) = intent.request_fatal_quit_with_dialog();
  assert_eq!(second_snap.sequence, first_snap.sequence);
  assert!(
    second_tx.is_none(),
    "duplicate fatal call must not open a second dialog"
  );

  let waiter = intent
    .take_fatal_dialog_waiter()
    .expect("first dialog registered waiter");
  first_tx.send(()).expect("dismiss dialog");
  waiter.await.expect("waiter wakes on dismissal");

  // After a normal Restart is committed, a late fatal call cannot override or claim a dialog.
  let committed_intent = ShutdownIntent::new();
  committed_intent.request(ShutdownAction::Restart);
  assert_eq!(
    committed_intent.commit_exit_action(),
    Some(CommittedExit {
      action: ShutdownAction::Restart,
      sequence: 1,
      exit_code: 0,
    })
  );
  let (late_snap, late_tx) = committed_intent.request_fatal_quit_with_dialog();
  assert_eq!(late_snap.action, Some(ShutdownAction::Restart));
  assert!(!late_snap.fatal);
  assert!(late_tx.is_none());
}

#[test]
fn initiating_cause_is_first_writer_wins_across_escalations_and_fatal_override() {
  let intent = ShutdownIntent::new();
  assert_eq!(intent.initiating_cause(), None);

  let s1 = intent.request_with_cause(ShutdownAction::StopServer, LifecycleCause::UserStop);
  assert_eq!(s1.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(s1.action, Some(ShutdownAction::StopServer));

  // Escalating StopServer -> Quit preserves UserStop initiating cause.
  let s2 = intent.request_with_cause(ShutdownAction::Quit, LifecycleCause::Exit);
  assert_eq!(s2.initiating_cause, Some(LifecycleCause::UserStop));
  assert_eq!(s2.action, Some(ShutdownAction::Quit));

  // Fatal override also preserves the original first-writer initiating cause.
  let (s3, _tx) = intent.request_fatal_quit_with_dialog();
  assert_eq!(s3.initiating_cause, Some(LifecycleCause::UserStop));
  assert!(s3.fatal);

  // Restore stop sets Restore cause and preserves it across Quit escalation.
  let restore_intent = ShutdownIntent::new();
  let r1 = restore_intent.request_stop_for_restore("op-123");
  assert_eq!(r1.initiating_cause, Some(LifecycleCause::Restore));
  assert_eq!(
    restore_intent.stop_server_operation_id().as_deref(),
    Some("op-123")
  );
  let r2 = restore_intent.request_with_cause(ShutdownAction::Quit, LifecycleCause::Exit);
  assert_eq!(r2.initiating_cause, Some(LifecycleCause::Restore));
  assert_eq!(r2.action, Some(ShutdownAction::Quit));

  // Fatal quit as first writer records Error (or explicit Crash).
  let fatal_intent = ShutdownIntent::new();
  let (f1, _tx2) = fatal_intent.request_fatal_quit_with_dialog_cause(LifecycleCause::Crash);
  assert_eq!(f1.initiating_cause, Some(LifecycleCause::Crash));
  assert!(f1.fatal);
}
