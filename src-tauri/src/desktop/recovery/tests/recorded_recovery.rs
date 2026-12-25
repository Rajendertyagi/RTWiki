use super::super::*;
use super::helpers::*;
use crate::core::config::DATABASE_FILENAME;
use crate::core::logging::create_console_logger;
use crate::features::backup::restore_service::{
  live_generation, reconcile_startup, GenerationState, StartupDecision,
};
use std::cell::RefCell;

#[tokio::test]
async fn an_older_quarantined_operation_is_selected_described_and_recovered() {
  let fixture = recovery_fixture(OLDER_ORIGINAL).await;
  let dir = fixture.dir.path();

  let startup = reconcile_startup(dir);
  assert!(
    matches!(
      &startup,
      StartupDecision::RecoveryRequired {
        operation_id: Some(id),
        ..
      } if id == OLDER_ID
    ),
    "{startup:?}"
  );
  // The dialog's own selection (used when startup names no id) is the same.
  let selected = recorded_recovery(dir)
    .expect("the selection reads")
    .expect("one operation carries recovery evidence");
  assert_eq!(selected.operation_id, OLDER_ID);

  let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover], &[true]);
  let logger = create_console_logger();
  let actions = RecordingActions {
    data_dir: dir,
    logger: logger.as_ref(),
    ids: RefCell::new(Vec::new()),
  };
  assert!(resolve_restore_recovery_loop(dir, &prompts, &actions));

  {
    let older_name = file_name(&fixture.older_preserved);
    let asked = prompts.asked.borrow();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains(OLDER_ID), "{}", asked[0]);
    assert!(asked[0].contains(older_name.as_str()), "{}", asked[0]);
    assert!(
      !asked[0].contains(NEWER_ID),
      "the dialog describes only the operation startup refused on: {}",
      asked[0]
    );
  }
  assert_eq!(
    *actions.ids.borrow(),
    vec![OLDER_ID.to_string()],
    "execution receives exactly the described operation"
  );

  // Recovery acted on the older operation's preserved snapshot, never the
  // newest unresolved one's.
  assert_eq!(live_title(dir).await, "Older");
  assert_eq!(
    live_generation(&dir.join(DATABASE_FILENAME)),
    GenerationState::Value(OLDER_ORIGINAL.to_string())
  );
  assert!(fixture.newer_preserved.is_file());
  assert_eq!(
    live_generation(&fixture.newer_preserved),
    GenerationState::Value(NEWER_RESTORED.to_string())
  );
  // The success message waited for this: the newer operation is the newest
  // unresolved record and now reconciles against the restored generation.
  assert_eq!(
    reconcile_startup(dir),
    StartupDecision::RecordUnsuccessful {
      operation_id: NEWER_ID.to_string()
    }
  );
  let notices = prompts.notices.borrow();
  assert_eq!(notices.len(), 1, "{notices:?}");
  assert!(
    notices[0].contains("RTWiki will start with it"),
    "{}",
    notices[0]
  );
}

/// A recovery can leave startup still refusing (here the newer unresolved
/// operation no longer matches any recorded generation). The stale decision
/// must never be reported as success: the loop notices and asks again.
#[tokio::test]
async fn a_recovery_that_leaves_startup_refusing_is_not_announced_as_success() {
  let fixture = recovery_fixture("generation-unrelated").await;
  let dir = fixture.dir.path();
  let prompts = ScriptedPrompts::new(&[RecoveryChoice::Recover, RecoveryChoice::Quit], &[true]);
  let logger = create_console_logger();
  let actions = RecordingActions {
    data_dir: dir,
    logger: logger.as_ref(),
    ids: RefCell::new(Vec::new()),
  };

  assert!(!resolve_restore_recovery_loop(dir, &prompts, &actions));
  assert_eq!(actions.ids.borrow().len(), 1);
  assert_eq!(prompts.asked.borrow().len(), 2, "the state is asked again");
  let notices = prompts.notices.borrow();
  assert_eq!(notices.len(), 1, "{notices:?}");
  assert!(notices[0].contains("still not settled"), "{}", notices[0]);
  assert!(
    !notices[0].contains("will start with it"),
    "a stale decision is never announced as success: {}",
    notices[0]
  );
}
