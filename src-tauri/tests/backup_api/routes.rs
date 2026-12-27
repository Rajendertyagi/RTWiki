use super::*;

// ---------------------------------------------------------------------------
// Backup routes (GET / inspect / settings / run)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_overview_returns_slots_settings_due_and_filenames() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let response = get(&fx.router, "/api/backup").await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  // The JSON shape and key order are part of the contract the settings panel
  // parses; the listings must not reorder them when they move off the worker.
  let keys: Vec<&str> = body
    .as_object()
    .expect("overview object")
    .keys()
    .map(String::as_str)
    .collect();
  assert_eq!(
    keys,
    ["backups", "settings", "due", "filenames", "prePreset"]
  );
  let slots: Vec<&str> = body["backups"]
    .as_array()
    .expect("backups")
    .iter()
    .map(|file| file["slot"].as_str().expect("slot"))
    .collect();
  assert_eq!(slots, ["daily", "weekly", "monthly"]);
  assert_eq!(body["backups"].as_array().expect("backups").len(), 3);
  assert_eq!(body["backups"][0]["slot"], json!("daily"));
  assert_eq!(body["backups"][0]["byteSize"], Value::Null);
  assert_eq!(
    body["settings"]["slots"]["daily"]["intervalHours"],
    json!(24)
  );
  assert_eq!(body["due"], json!(["daily", "weekly", "monthly"]));
  assert_eq!(body["filenames"]["daily"], json!("rtwiki-backup-daily"));
  assert_eq!(body["filenames"]["weekly"], json!("rtwiki-backup-weekly"));
  assert_eq!(body["filenames"]["monthly"], json!("rtwiki-backup-monthly"));
  assert_eq!(
    body["prePreset"],
    json!([]),
    "no timetable snapshots yet; the field is additive"
  );
}

#[tokio::test]
async fn the_overview_lists_pre_preset_snapshots_newest_first() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
  let older = "rtwiki-pre-preset-2026-12-18T10-00-00-000Z.sqlite";
  let newer = "rtwiki-pre-preset-2026-12-18T11-00-00-000Z.sqlite";
  for name in [older, newer] {
    std::fs::write(fx.backups_dir().join(name), b"SQLite format 3\0").expect("snapshot");
  }
  // A slot file and an unrelated file are not snapshots.
  std::fs::write(fx.backups_dir().join("rtwiki-backup-daily"), b"slot").expect("slot");
  std::fs::write(fx.backups_dir().join("notes.txt"), b"other").expect("other");

  let overview = get(&fx.router, "/api/backup").await.json();
  let snapshots = overview["prePreset"].as_array().expect("prePreset");
  let names: Vec<&str> = snapshots
    .iter()
    .map(|snapshot| snapshot["filename"].as_str().expect("filename"))
    .collect();
  assert_eq!(names, [newer, older]);
  assert_eq!(snapshots[0]["byteSize"], json!(16));
  assert!(snapshots[0]["modifiedAt"].is_string());
  assert!(snapshots[0]["path"]
    .as_str()
    .expect("path")
    .ends_with(&format!("backups/{newer}")));
}

/// The overview computes due slots from the schedule it already read: no
/// second database round-trip. Proven by stopping job admission *after* the
/// settings read is queued but *before* it runs: the queued read is still
/// drained, while any extra read would be refused and turn the route into a
/// 500.
#[tokio::test]
async fn overview_due_is_computed_from_the_settings_it_read_once() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let now = chrono::Utc::now();
  let settings = settings_with(
    slot_settings(true, 24, None),                     // never run: due
    slot_settings(false, 168, None),                   // disabled: not due
    slot_settings(true, 720, Some(&now.to_rfc3339())), // just ran: not due
  );
  write_settings(&fx.worker, settings.clone()).await;
  assert_eq!(
    due_slots_from_settings(&settings, now)
      .iter()
      .map(|slot| slot.as_str())
      .collect::<Vec<_>>(),
    ["daily"],
    "the fixture is mixed: only daily is due"
  );

  // Hold the worker so the overview's settings read queues behind one job and
  // cannot run yet.
  let (entered_tx, entered_rx) = std::sync::mpsc::channel();
  let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
  let hold = tokio::spawn({
    let worker = fx.worker.clone();
    async move {
      worker
        .submit(move |_conn| {
          entered_tx.send(()).expect("worker entered");
          release_rx.recv().expect("hold released");
          Ok(())
        })
        .await
    }
  });
  // Poll the hold task so its job is sent, then wait until the worker thread
  // is inside it.
  tokio::task::yield_now().await;
  entered_rx.recv().expect("worker is held");

  // Start the overview; it can only get as far as queueing its settings read.
  let request = tokio::spawn({
    let router = fx.router.clone();
    async move { get(&router, "/api/backup").await }
  });
  // A single poll runs the handler to its first await, the queued read (the
  // current-thread test runtime only polls the spawned task on a yield).
  tokio::task::yield_now().await;

  // No further jobs are admitted. The read already queued is drained; a
  // second due query would be refused.
  fx.worker.begin_shutdown();

  release_tx.send(()).expect("release the worker");
  hold
    .await
    .expect("hold task joins")
    .expect("hold job succeeds");
  let response = request.await.expect("request task joins");
  assert_eq!(response.status, StatusCode::OK, "{}", response.body);
  assert_eq!(
    response.json()["due"],
    json!(["daily"]),
    "due comes from the settings already loaded, not a second read"
  );
}

#[tokio::test]
async fn overview_database_failure_is_a_logged_generic_500() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  // No further DB jobs are accepted, so the settings read fails.
  fx.worker.begin_shutdown();
  let response = get(&fx.router, "/api/backup").await;
  assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    response.json(),
    json!({"error": "Internal server error", "code": "internal_error"})
  );
  assert_eq!(fx.logger.count("error", "backup_overview_failed"), 1);
  let details = fx.logger.details("error", "backup_overview_failed");
  assert!(
    details[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {details:?}"
  );
  assert!(
    !response.body.contains("database worker"),
    "the detail never reaches the client: {}",
    response.body
  );
}

#[tokio::test]
async fn run_database_failure_is_a_logged_generic_500() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  fx.worker.begin_shutdown();
  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "daily"})).await;
  assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    response.json(),
    json!({"error": "Internal server error", "code": "internal_error"})
  );
  assert_eq!(fx.logger.count("error", "backup_run_failed"), 1);
  let details = fx.logger.details("error", "backup_run_failed");
  assert!(
    details[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {details:?}"
  );
  assert!(!response.body.contains("database worker"));
}

#[tokio::test]
async fn every_backup_route_reports_unavailable_without_a_data_directory() {
  let _guard = test_guard().await;
  let fx = make_fixture_with(true);
  for response in [
    get(&fx.router, "/api/backup").await,
    get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-daily").await,
    put_json(&fx.router, "/api/backup/settings", &json!({"slots": {}})).await,
    post_json(&fx.router, "/api/backup/run", &json!({"slot": "daily"})).await,
  ] {
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
      response.json(),
      json!({"error": "Backup is unavailable", "code": "service_unavailable"})
    );
  }
}

#[tokio::test]
async fn settings_round_trip_and_scheduler_enable_disable() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  // Enable only the monthly at a custom interval.
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {
      "daily": {"enabled": false},
      "monthly": {"intervalHours": 48}
    }}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["slots"]["daily"]["enabled"], json!(false));
  assert_eq!(body["slots"]["daily"]["intervalHours"], json!(24));
  assert_eq!(body["slots"]["monthly"]["enabled"], json!(true));
  assert_eq!(body["slots"]["monthly"]["intervalHours"], json!(48));

  // Persisted, and the scheduler's due list respects it: weekly and monthly
  // have never run, daily is disabled.
  let overview = get(&fx.router, "/api/backup").await.json();
  assert_eq!(
    overview["settings"]["slots"]["monthly"]["intervalHours"],
    json!(48)
  );
  assert_eq!(overview["due"], json!(["weekly", "monthly"]));

  // Unknown slots and non-record entries are ignored, as Bun's loop skips them.
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"hourly": {"enabled": false}, "weekly": 7}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(response.json()["slots"]["weekly"]["enabled"], json!(true));
}

#[tokio::test]
async fn a_settings_put_merges_every_slot_in_one_write() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {
      "daily": {"enabled": false, "intervalHours": 5},
      "weekly": {"enabled": false},
      "monthly": {"intervalHours": 720}
    }}),
  )
  .await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  for slot in ["daily", "weekly", "monthly"] {
    assert_eq!(
      body["slots"][slot]["enabled"],
      json!(slot == "monthly"),
      "{slot}"
    );
  }
  assert_eq!(body["slots"]["daily"]["intervalHours"], json!(5));
  assert_eq!(body["slots"]["weekly"]["intervalHours"], json!(168));
  assert_eq!(body["slots"]["monthly"]["intervalHours"], json!(720));

  // The persisted row is exactly the response: the merge ran in one closure,
  // so no update can be lost between a read and a write.
  let settings = read_settings(&fx.worker).await;
  assert_eq!(settings.slots[0].1.interval_hours, 5);
  assert!(!settings.slots[1].1.enabled);
}

#[tokio::test]
async fn settings_refusals_match_bun() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  for body in [json!({}), json!({"slots": []}), json!({"slots": 3})] {
    let response = put_json(&fx.router, "/api/backup/settings", &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
      response.json(),
      json!({"error": "Invalid settings", "code": "invalid_request"})
    );
  }

  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"daily": {"intervalHours": 0}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "Invalid interval for daily", "code": "invalid_request"})
  );

  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"weekly": {"intervalHours": null}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "Invalid interval for weekly", "code": "invalid_request"})
  );

  // Nothing was persisted by any refusal.
  let settings = read_settings(&fx.worker).await;
  assert_eq!(settings.slots[0].1.interval_hours, 24);
  assert_eq!(settings.slots[1].1.interval_hours, 168);
}

/// A database failure while writing the schedule is a server error, not a
/// client one: generic 500 body, typed detail only in the log. A rejected
/// value keeps Bun's 400 with its message.
#[tokio::test]
async fn settings_put_database_failure_is_a_logged_generic_500_and_invalid_stays_400() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"daily": {"intervalHours": 0}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "Invalid interval for daily", "code": "invalid_request"})
  );
  assert_eq!(fx.logger.count("error", "backup_settings_write_failed"), 0);

  fx.worker.begin_shutdown();
  let response = put_json(
    &fx.router,
    "/api/backup/settings",
    &json!({"slots": {"daily": {"enabled": false}}}),
  )
  .await;
  assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    response.json(),
    json!({"error": "Internal server error", "code": "internal_error"})
  );
  assert_eq!(fx.logger.count("error", "backup_settings_write_failed"), 1);
  let details = fx.logger.details("error", "backup_settings_write_failed");
  assert!(
    details[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {details:?}"
  );
  assert!(
    !response.body.contains("database worker"),
    "the detail never reaches the client: {}",
    response.body
  );
}

#[tokio::test]
async fn run_takes_a_backup_and_follows_bun_by_not_stamping_last_run() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "daily"})).await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  assert_eq!(body["slot"], json!("daily"));
  assert!(body["byteSize"].as_u64().expect("byteSize") > 0);
  assert!(backup_of(&fx, BackupSlot::Daily).exists());

  // Bun's run route calls createBackup only: the slot stays due and is NOT
  // stamped. (The task brief expected a stamp; the Bun source is authoritative.)
  assert_eq!(read_settings(&fx.worker).await.slots[0].1.last_run_at, None);
  assert!(get(&fx.router, "/api/backup").await.json()["due"]
    .as_array()
    .expect("due")
    .contains(&json!("daily")));

  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "hourly"})).await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "Unknown backup period", "code": "invalid_request"})
  );

  let response = post_json(&fx.router, "/api/backup/run", &json!({})).await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "Unknown backup period", "code": "invalid_request"})
  );

  // A classified service failure is a 409 with the reason code, not a 500.
  std::fs::remove_dir_all(fx.backups_dir()).expect("remove backups dir");
  std::fs::write(fx.backups_dir(), "not a directory").expect("backups as file");
  let response = post_json(&fx.router, "/api/backup/run", &json!({"slot": "weekly"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": "unavailable"})
  );
  assert_eq!(fx.logger.count("warn", "backup_manual_failed"), 1);
}

#[tokio::test]
async fn inspect_route_reports_verdicts_and_path_refusals() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  take_backup(&fx, BackupSlot::Daily).await;

  let response = get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-daily").await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  assert!(body["candidate"]["byteSize"].as_u64().expect("size") > 0);
  assert!(body["candidate"]["path"]
    .as_str()
    .expect("path")
    .ends_with("backups/rtwiki-backup-daily"));

  let response = get(&fx.router, "/api/backup/inspect").await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(
    response.json(),
    json!({"error": "A backup file is required", "code": "invalid_request"})
  );

  let response = get(&fx.router, "/api/backup/inspect?file=..%2Frtwiki.sqlite").await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(
    response.json(),
    json!({"kind": "path-outside-backups", "filename": "../rtwiki.sqlite"})
  );

  let response = get(&fx.router, "/api/backup/inspect?file=rtwiki-backup-monthly").await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": "not-a-file"})
  );
}

#[tokio::test]
async fn wrong_methods_fall_through_to_buns_not_found() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  for (method, path) in [
    (Method::DELETE, "/api/backup/run"),
    (Method::POST, "/api/backup/inspect"),
    (Method::GET, "/api/backup/settings"),
    (Method::PUT, "/api/backup"),
  ] {
    let response = send(&fx.router, method.clone(), &url(path), None, "").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND, "{method} {path}");
    assert_eq!(
      response.json(),
      json!({"error": "Not found", "code": "not_found"}),
      "{method} {path}"
    );
  }
}

#[tokio::test]
async fn restore_request_preflight_matches_bun() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  // The route itself (202 swap, 409 refusals, rollback) is covered by
  // `backup_restore.rs`; this pins the preflight in Bun's order: token
  // first, then the JSON body, then a filename.
  let request = |token: Option<&str>, body: &str, content_type: Option<&str>| {
    let mut builder = Request::builder()
      .method(Method::POST)
      .uri(url("/api/backup/restore"))
      .header("host", HOST);
    if let Some(token) = token {
      builder = builder.header("x-rtwiki-shutdown-token", token);
    }
    if let Some(content_type) = content_type {
      builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder.body(Body::from(body.to_string())).expect("request")
  };

  let token = fx.state.shutdown_token.clone();
  let response = rtwiki_lib::features::backup::restore_preflight(
    request(None, "{}", Some("application/json")),
    &token,
  )
  .await
  .expect_err("no token");
  assert_eq!(response.status(), StatusCode::FORBIDDEN);

  let response = rtwiki_lib::features::backup::restore_preflight(
    request(Some("wrong"), "{}", Some("application/json")),
    &token,
  )
  .await
  .expect_err("wrong token");
  assert_eq!(response.status(), StatusCode::FORBIDDEN);

  let response = rtwiki_lib::features::backup::restore_preflight(
    request(Some(&token), "{\"file\":\"\"}", Some("application/json")),
    &token,
  )
  .await
  .expect_err("empty filename");
  assert_eq!(response.status(), StatusCode::BAD_REQUEST);

  let parsed = rtwiki_lib::features::backup::restore_preflight(
    request(
      Some(&token),
      "{\"file\":\"rtwiki-backup-daily\"}",
      Some("application/json"),
    ),
    &token,
  )
  .await
  .expect("valid preflight");
  assert_eq!(parsed.filename, "rtwiki-backup-daily");
  assert_eq!(
    parsed.operation_id, None,
    "the server generates one when absent"
  );

  let parsed = rtwiki_lib::features::backup::restore_preflight(
    request(
      Some(&token),
      "{\"file\":\"rtwiki-backup-daily\",\"operationId\":\"6f1c2a9e-4b3d-4f8a-9c1e-2d7b0a5e8f31\"}",
      Some("application/json"),
    ),
    &token,
  )
  .await
  .expect("valid preflight with an operation id");
  assert_eq!(
    parsed.operation_id.as_deref(),
    Some("6f1c2a9e-4b3d-4f8a-9c1e-2d7b0a5e8f31")
  );

  let response = rtwiki_lib::features::backup::restore_preflight(
    request(
      Some(&token),
      "{\"file\":\"rtwiki-backup-daily\",\"operationId\":\"not-a-uuid\"}",
      Some("application/json"),
    ),
    &token,
  )
  .await
  .expect_err("a malformed operation id is refused");
  assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
