use super::super::prompts::*;
use super::super::*;
use super::helpers::*;
use std::path::PathBuf;
use tauri_plugin_dialog::MessageDialogResult;

#[test]
fn dialog_results_map_to_the_expected_choice() {
  use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

  assert_eq!(choice_from_result(Yes), RecoveryChoice::Recover);
  assert_eq!(choice_from_result(No), RecoveryChoice::RestorePrevious);
  assert_eq!(
    choice_from_result(Custom(RECOVER_LABEL.to_string())),
    RecoveryChoice::Recover
  );
  assert_eq!(
    choice_from_result(Custom(RESTORE_PREVIOUS_LABEL.to_string())),
    RecoveryChoice::RestorePrevious
  );
  assert_eq!(
    choice_from_result(Custom(QUIT_LABEL.to_string())),
    RecoveryChoice::Quit
  );
  // A dialog nobody answered (timeout => Cancel) quits instead of recovering.
  assert_eq!(choice_from_result(Cancel), RecoveryChoice::Quit);
  assert_eq!(choice_from_result(Ok), RecoveryChoice::Quit);
  assert_eq!(
    choice_from_result(Custom("something else".to_string())),
    RecoveryChoice::Quit
  );
}

#[test]
fn the_confirmation_maps_only_an_explicit_ok_or_recovery_answer() {
  use MessageDialogResult::{Cancel, Custom, No, Ok, Yes};

  assert!(confirm_from_result(Ok));
  assert!(confirm_from_result(Custom(RECOVER_LABEL.to_string())));
  assert!(confirm_from_result(Custom(
    RESTORE_PREVIOUS_LABEL.to_string()
  )));
  assert!(!confirm_from_result(Cancel));
  assert!(!confirm_from_result(Custom(CANCEL_LABEL.to_string())));
  assert!(!confirm_from_result(Yes));
  assert!(!confirm_from_result(No));
}

#[test]
fn a_quit_choice_stops_startup() {
  let dir = interrupted_dir();
  let prompts = ScriptedPrompts::new(&[RecoveryChoice::Quit], &[]);
  let actions = ScriptedActions::default();

  assert!(!resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert_eq!(prompts.asked.borrow().len(), 1);
  assert_eq!(actions.calls.get(), 0);
}

#[test]
fn a_settled_leftover_starts_without_asking() {
  let dir = settled_leftover_dir();
  let prompts = ScriptedPrompts::default();
  let actions = ScriptedActions::default();

  assert!(resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert!(prompts.asked.borrow().is_empty());
  assert_eq!(actions.calls.get(), 0);
}

/// A scripted recovery that leaves startup refusing is reported and asked
/// again, never announced as success. The notice names only the recovered
/// file, never its directory.
#[test]
fn a_confirmed_recovery_that_does_not_settle_is_not_announced_as_success() {
  let dir = interrupted_dir();
  let prompts = ScriptedPrompts::new(
    &[RecoveryChoice::RestorePrevious, RecoveryChoice::Quit],
    &[true],
  );
  let actions = ScriptedActions::new(&[Ok(Some(PathBuf::from(
    "D:/somewhere/data/rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite",
  )))]);

  assert!(!resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert_eq!(actions.calls.get(), 1);
  assert_eq!(
    prompts.asked.borrow().len(),
    2,
    "the still-refusing state is asked again"
  );
  let notices = prompts.notices.borrow();
  assert_eq!(notices.len(), 1, "{notices:?}");
  assert!(
    notices[0].contains("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite"),
    "{}",
    notices[0]
  );
  assert!(
    !notices[0].contains("somewhere"),
    "the notice names the file, never its directory: {}",
    notices[0]
  );
  assert!(
    !notices[0].contains("will start with it"),
    "a stale decision is never announced as success: {}",
    notices[0]
  );
}

#[test]
fn a_declined_confirmation_asks_again_without_recovering() {
  let dir = interrupted_dir();
  let prompts = ScriptedPrompts::new(
    &[
      RecoveryChoice::Recover,
      RecoveryChoice::RestorePrevious,
      RecoveryChoice::Quit,
    ],
    &[false, false],
  );
  let actions = ScriptedActions::default();

  assert!(!resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert_eq!(
    actions.calls.get(),
    0,
    "a declined confirmation never recovers"
  );
  // Both entries ask the same confirmation: each declined question returned
  // to the choice instead of running the recovery.
  assert_eq!(prompts.asked.borrow().len(), 3);
}

#[test]
fn a_recovery_error_notices_and_keeps_the_loop() {
  let dir = interrupted_dir();
  let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
  let actions = ScriptedActions::new(&[Err("the ledger cannot be read".to_string())]);

  assert!(!resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert_eq!(actions.calls.get(), 1);
  assert_eq!(prompts.asked.borrow().len(), 2, "the loop asks again");
  let notices = prompts.notices.borrow();
  assert_eq!(notices.len(), 1, "{notices:?}");
  assert!(
    notices[0].contains("the ledger cannot be read"),
    "{}",
    notices[0]
  );
}

#[test]
fn an_unrecorded_recovery_notices_and_keeps_asking() {
  let dir = interrupted_dir();
  let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
  let actions = ScriptedActions::new(&[Ok(None)]);

  assert!(!resolve_restore_recovery_loop(
    dir.path(),
    &prompts,
    &actions
  ));
  assert_eq!(actions.calls.get(), 1);
  assert_eq!(prompts.asked.borrow().len(), 2);
  let notices = prompts.notices.borrow();
  assert_eq!(notices.len(), 1, "{notices:?}");
  assert!(notices[0].contains("no recorded restore"), "{}", notices[0]);
}
