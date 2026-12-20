use super::*;

// ---------------------------------------------------------------------------
// Route: success and refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn restore_route_swaps_the_database_keeps_the_backup_and_requests_shutdown() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Alpha").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");

  // Change the wiki after the backup, so the restore is visibly a rollback.
  insert_page(&fx.worker, "p2", "After").await;
  assert_eq!(page_titles(&fx.database_path()), ["After", "Alpha"]);

  let token = fx.state.shutdown_token.clone();
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  let preserved = body["preRestore"].as_str().expect("preRestore path");
  assert!(preserved.contains("rtwiki.pre-restore-"));
  assert!(preserved.ends_with("rtwiki.sqlite"));

  // The database is now the backup's content, the backup file survives, and
  // the previous database is kept aside.
  assert_eq!(page_titles(&fx.database_path()), ["Alpha"]);
  assert_eq!(
    std::fs::read(&backup).expect("backup still there"),
    backup_bytes
  );
  assert!(Path::new(preserved).exists());
  assert_eq!(page_titles(Path::new(preserved)), ["After", "Alpha"]);
  // The route requested shutdown (Bun's fire-and-forget coordinator call).
  assert!(fx.state.shutdown_signal.is_cancelled());
  // Left closed for the shutdown that follows, exactly as Bun leaves it.
  assert!(fx.worker.is_shutdown());
  assert_eq!(fx.logger.count("info", "restore_written"), 1);
  assert_eq!(fx.logger.count("info", "restore_accepted"), 1);
}

#[tokio::test]
async fn restore_route_refusals_match_bun() {
  let _guard = test_guard().await;

  // 503: empty data directory, checked before the token.
  let empty = make_fixture_with(true);
  let token = empty.state.shutdown_token.clone();
  let response = post_restore(&empty, Some(&token), &json!({"file": "x"})).await;
  assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
  assert_eq!(response.json(), json!({"error": "Backup is unavailable"}));

  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  // 403: token first, before the body.
  for refused in [None, Some("wrong")] {
    let response = post_restore(&fx, refused, &json!({"file": "x"})).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert_eq!(response.json(), json!({"error": "Invalid shutdown token"}));
  }

  // 400: body and filename.
  let response = send(
    &fx.router,
    Method::POST,
    &url("/api/backup/restore"),
    Some("application/json"),
    Some(&token),
    "",
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json(), json!({"error": "Empty request body"}));

  for body in [json!({}), json!({"file": ""}), json!({"file": 7})] {
    let response = post_restore(&fx, Some(&token), &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      response.json(),
      json!({"error": "A backup file is required"})
    );
  }

  // 409: an invalid candidate (Bun answers every restore failure at 409).
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "invalid", "outcome": {"ok": false, "reason": "not-a-file"}}})
  );
  // The database was not touched and is still usable.
  insert_page(&fx.worker, "still", "Usable").await;
  assert!(!fx.state.shutdown_signal.is_cancelled());
  assert_eq!(fx.logger.count("warn", "restore_refused"), 1);
}

/// P1.2: once shutdown has closed admission, the restore route refuses with
/// the typed reason instead of starting a restore. The barrier is deliberately
/// not committed: dropping it reopens admission for the rest of this binary.
#[tokio::test]
async fn restore_route_refuses_once_shutdown_closed_admission() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  let barrier = restore_gate()
    .begin_shutdown(Duration::from_secs(1))
    .await
    .expect("admission closes");
  assert_eq!(restore_gate().admission(), RestoreAdmission::Quiescing);

  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "admission-closed"}})
  );
  assert_eq!(fx.logger.count("warn", "restore_refused"), 1);
  assert!(!fx.state.shutdown_signal.is_cancelled());
  // Nothing was opened or moved: the worker still serves.
  insert_page(&fx.worker, "still", "Usable").await;

  drop(barrier);
  assert_eq!(
    restore_gate().admission(),
    RestoreAdmission::Running,
    "the uncommitted barrier reopens admission"
  );
}

#[tokio::test]
async fn restore_brings_settings_back_from_the_backup() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  exec(
    &fx.worker,
    "UPDATE settings SET value = '\"quit\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  take_backup(&fx).await;
  exec(
    &fx.worker,
    "UPDATE settings SET value = '\"minimize\"' WHERE key = 'desktop.closeBehavior';",
  )
  .await;
  assert_eq!(
    setting_value(&fx.database_path(), "desktop.closeBehavior").as_deref(),
    Some("\"minimize\"")
  );

  let token = fx.state.shutdown_token.clone();
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  // A backup is a full workspace snapshot: settings are restored too.
  assert_eq!(
    setting_value(&fx.database_path(), "desktop.closeBehavior").as_deref(),
    Some("\"quit\"")
  );
}
