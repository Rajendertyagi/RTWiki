use super::*;
use rtwiki_lib::features::schedule::SNAPSHOT_FAILED_MESSAGE;

/// A failed DB read answers Bun's generic 500 and logs the typed detail.
#[tokio::test]
async fn database_failures_log_the_detail_and_answer_the_generic_500() {
  let fx = make_fixture();
  fx.worker.begin_shutdown();

  let res = get(&fx.router, "/api/schedule/entries").await;
  assert_eq!(
    res.status,
    StatusCode::INTERNAL_SERVER_ERROR,
    "{}",
    res.body
  );
  assert_eq!(
    json_body(&res),
    json!({"error": "Internal server error", "code": "internal_error"})
  );
  assert!(
    !res.body.contains("database worker"),
    "the detail never reaches the client: {}",
    res.body
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|schedule request failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"schedule_request_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {}",
    events[0]
  );
}

/// A refused replace still answers the one user-facing message, while the
/// underlying io detail reaches the log.
#[tokio::test]
async fn snapshot_failures_log_the_underlying_detail_and_keep_the_generic_message() {
  let fx = make_fixture();
  create_entry_ok(&fx.router, weekly_entry()).await;
  // A file where the backups directory belongs: creating it fails with an
  // io error whose text is now logged instead of discarded.
  std::fs::create_dir_all(&fx.data_dir).expect("data dir");
  std::fs::write(fx.data_dir.join("backups"), b"not a directory").expect("blocker");

  let res = post_json(
    &fx.router,
    "/api/schedule/presets/apply?confirm=permanent",
    &json!({"source": {"type": "builtin", "key": "builtin:blank"}, "mode": "replace"}),
  )
  .await;
  assert_eq!(
    res.status,
    StatusCode::INTERNAL_SERVER_ERROR,
    "{}",
    res.body
  );
  assert_eq!(
    json_body(&res),
    json!({"error": SNAPSHOT_FAILED_MESSAGE, "code": "internal_error"})
  );
  assert!(
    !res.body.contains("backups directory") && !res.body.contains("os error"),
    "the io detail never reaches the client: {}",
    res.body
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|schedule snapshot failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"schedule_snapshot_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("could not create the backups directory"),
    "the underlying io detail is kept for the log: {}",
    events[0]
  );

  assert_eq!(
    entry_count(&fx.router).await,
    1,
    "nothing was deleted without a snapshot"
  );
}
