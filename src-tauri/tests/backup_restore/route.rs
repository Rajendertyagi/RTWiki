use super::*;
use rtwiki_lib::features::backup::restore_service::{inspect_control_ledger, ControlLedgerRead};

// ---------------------------------------------------------------------------
// Route: start operation, status, refusals
// ---------------------------------------------------------------------------

fn new_operation_id() -> String {
  uuid::Uuid::new_v4().to_string()
}

async fn get_status(fx: &Fixture, operation_id: Option<&str>) -> HttpResponse {
  let path = match operation_id {
    Some(id) => format!("/api/backup/restore/status?operationId={id}"),
    None => "/api/backup/restore/status".to_string(),
  };
  send(&fx.router, Method::GET, &url(&path), None, None, "").await
}

#[tokio::test]
async fn restore_route_starts_the_operation_keeps_the_backup_and_requests_shutdown() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Alpha").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");

  // Change the wiki after the backup, so the restore is visibly a rollback.
  insert_page(&fx.worker, "p2", "After").await;
  assert_eq!(page_titles(&fx.database_path()), ["After", "Alpha"]);

  let token = fx.state.shutdown_token.clone();
  let operation_id = new_operation_id();
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": operation_id}),
  )
  .await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  let body = response.json();
  assert_eq!(body["ok"], json!(true));
  assert_eq!(body["operationId"], json!(operation_id));
  assert_eq!(body["stage"], json!("accepted"));
  assert_eq!(body["state"], json!("starting"));

  wait_for_restore_state(&operation_id, "succeeded").await;

  // The database is now the backup's content, the backup file survives, and
  // the previous database is kept aside.
  assert_eq!(page_titles(&fx.database_path()), ["Alpha"]);
  assert_eq!(
    std::fs::read(&backup).expect("backup still there"),
    backup_bytes
  );
  let leftover = assess_restore_leftovers(&fx.data_dir()).expect("kept previous database");
  assert!(matches!(leftover, RestoreLeftover::Completed { .. }));
  let preserved = leftover
    .pre_restore()
    .iter()
    .find(|path| path.to_string_lossy().ends_with("rtwiki.sqlite"))
    .expect("preserved main database")
    .clone();
  assert_eq!(page_titles(&preserved), ["After", "Alpha"]);
  // The completed operation keeps its metadata for a terminal poll, instead of
  // degrading to a bare id.
  let status = rtwiki_lib::features::backup::live_restore_status(Some(&operation_id))
    .expect("the completed operation is retained");
  assert_eq!(status.state(), "succeeded");
  assert_eq!(
    status.candidate_filename.as_deref(),
    Some("rtwiki-backup-daily")
  );
  assert!(status.pre_restore_filename.is_some());
  assert_ne!(
    status.worker_state,
    rtwiki_lib::features::backup::JournalWorkerState::Unknown
  );
  // The supervisor requested shutdown (`StopServer` on `ShutdownIntent`).
  let snap = tokio::time::timeout(TIMEOUT, fx.state.shutdown_intent.wait_for_change(0))
    .await
    .expect("the supervisor requests shutdown");
  assert_eq!(
    snap.action,
    Some(rtwiki_lib::core::shutdown_intent::ShutdownAction::StopServer)
  );
  // Left closed for the shutdown that follows, exactly as Bun leaves it.
  assert!(fx.worker.is_shutdown());
  assert_eq!(fx.logger.count("info", "restore_written"), 1);
  assert_eq!(fx.logger.count("info", "restore_accepted"), 1);
}

/// The status route answers from the live process and, when the process has no
/// in-memory record, from the durable control ledger alone.
#[tokio::test]
async fn the_status_route_reports_live_and_journaled_operations() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  // Nothing recorded.
  let response = get_status(&fx, None).await;
  assert_eq!(response.status, StatusCode::OK);
  assert_eq!(response.json()["operation"], json!(null));
  assert_eq!(response.json()["restoreReady"], json!(true));
  assert!(response.json()["bootId"].is_string());

  // An explicit unknown id is not a success.
  let response = get_status(&fx, Some(&new_operation_id())).await;
  assert_eq!(response.status, StatusCode::NOT_FOUND);

  // A durable accepted record is visible from the control ledger.
  let interrupted_id = new_operation_id();
  let data_dir = fx.data_dir();
  let operation = RestoreOperation::with_id(data_dir.clone(), interrupted_id.clone());
  accept_restore_operation(
    restore_gate(),
    &fx.worker,
    data_dir.clone(),
    &operation,
    Some("rtwiki-backup-daily".to_string()),
  )
  .await
  .expect("accept");
  operation
    .enter(RestoreStage::PreservingLiveDatabase)
    .expect("stage");
  let settled = finish_restore_operation(
    &operation,
    RestoreSettlement::NeedsRecovery {
      detail: "interrupted".to_string(),
    },
  )
  .await;
  assert!(matches!(settled, RestoreSettlement::NeedsRecovery { .. }));

  let response = get_status(&fx, Some(&interrupted_id)).await;
  assert_eq!(response.status, StatusCode::OK);
  let body = response.json();
  assert_eq!(body["operation"]["operationId"], json!(interrupted_id));
  assert_eq!(body["operation"]["stage"], json!("needs_recovery"));
  assert_eq!(body["operation"]["state"], json!("needs_recovery"));
  assert!(body["bootId"].is_string());
  assert_eq!(body["restoreReady"], false);
  // Without a filter it reports the recorded operation too.
  let response = get_status(&fx, None).await;
  assert_eq!(
    response.json()["operation"]["operationId"],
    json!(interrupted_id)
  );
}

#[tokio::test]
async fn restore_route_refusals_match_bun() {
  let _guard = test_guard().await;

  // 503: empty data directory, checked before the token.
  let empty = make_fixture_with(true);
  let token = empty.state.shutdown_token.clone();
  let response = post_restore(&empty, Some(&token), &json!({"file": "x"})).await;
  assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
  assert_eq!(
    response.json(),
    json!({"error": "Backup is unavailable", "code": "service_unavailable"})
  );

  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  // 403: token first, before the body.
  for refused in [None, Some("wrong")] {
    let response = post_restore(&fx, refused, &json!({"file": "x"})).await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert_eq!(
      response.json(),
      json!({
        "ok": false,
        "error": "Invalid shutdown token",
        "reason": {"kind": "invalid-shutdown-token", "message": "Invalid shutdown token"}
      })
    );
  }

  // 400: body, filename and operation id.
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
  assert_eq!(response.json()["ok"], json!(false));
  assert_eq!(response.json()["reason"]["kind"], json!("invalid-request"));

  for body in [json!({}), json!({"file": ""}), json!({"file": 7})] {
    let response = post_restore(&fx, Some(&token), &body).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(response.json()["ok"], json!(false));
    assert_eq!(response.json()["reason"]["kind"], json!("invalid-request"));
  }
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": "not-a-uuid"}),
  )
  .await;
  assert_eq!(response.status, StatusCode::BAD_REQUEST);
  assert_eq!(response.json()["ok"], json!(false));
  assert_eq!(response.json()["reason"]["kind"], json!("invalid-request"));

  // An invalid candidate is accepted as an operation and fails asynchronously
  // (the 202 contract): the outcome is read from the status endpoint.
  let operation_id = new_operation_id();
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": operation_id}),
  )
  .await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  wait_for_restore_state(&operation_id, "failed").await;
  // The database was not touched and is still usable.
  insert_page(&fx.worker, "still", "Usable").await;
  assert!(!fx.state.shutdown_intent.is_requested());
  assert_eq!(fx.logger.count("warn", "restore_refused"), 1);
}

/// A request filename that is a path (or an NTFS stream) is refused before any
/// durable record is written: an accepted row carrying such a candidate can
/// never be settled, and would disable restores permanently after a restart.
#[tokio::test]
async fn restore_route_refuses_a_path_candidate_without_recording_it() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  for file in [
    "../rtwiki.sqlite",
    "backups\\rtwiki.sqlite",
    "C:\\rtwiki.sqlite",
    "rtwiki.sqlite:stream",
  ] {
    let response = post_restore(&fx, Some(&token), &json!({"file": file})).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{file}");
    assert_eq!(
      response.json(),
      json!({"ok": false, "reason": {"kind": "invalid-candidate", "filename": file}}),
      "{file}"
    );
  }

  // Nothing durable was written...
  match inspect_control_ledger(&fx.data_dir()) {
    ControlLedgerRead::Ready(snapshot) => {
      assert!(!snapshot.has_history(), "no durable row for a refused name")
    }
    other => panic!("expected the ready empty ledger: {other:?}"),
  }
  // ...and no history latch: a well-formed request is still admitted.
  let operation_id = new_operation_id();
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": operation_id}),
  )
  .await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  wait_for_restore_state(&operation_id, "failed").await;
}

/// P1.2/P2.1: once shutdown has closed admission, the restore route refuses
/// with the typed reason instead of starting a restore. The barrier is
/// deliberately not committed: dropping it reopens admission for the rest of
/// this binary.
#[tokio::test]
async fn restore_route_refuses_once_shutdown_closed_admission() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  let barrier = restore_gate()
    .begin_shutdown(Duration::from_secs(1))
    .await
    .expect("admission closes");
  assert_eq!(restore_gate().admission(), RestoreAdmission::Stopped);

  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "admission-closed"}})
  );
  assert_eq!(fx.logger.count("warn", "restore_refused"), 1);
  assert!(!fx.state.shutdown_intent.is_requested());
  // Nothing was opened or moved: the worker still serves.
  insert_page(&fx.worker, "still", "Usable").await;

  drop(barrier);
  assert_eq!(
    restore_gate().admission(),
    RestoreAdmission::Running,
    "the uncommitted barrier reopens admission"
  );
}

/// P2.1: one restore at a time, and a completed operation id is never executed
/// twice.
#[tokio::test]
async fn the_route_refuses_an_overlapping_or_repeated_operation() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let token = fx.state.shutdown_token.clone();

  // A running restore already owns the gate permit (the exact native path).
  let running_id = new_operation_id();
  let claimed = RestoreOperation::with_id(fx.data_dir(), running_id.clone());
  let permit = restore_gate()
    .try_acquire(fx.worker.clone(), Arc::clone(&claimed))
    .expect("claim gate");
  accept_restore_operation(restore_gate(), &fx.worker, fx.data_dir(), &claimed, None)
    .await
    .expect("accept");
  let response = post_restore(&fx, Some(&token), &json!({"file": "rtwiki-backup-daily"})).await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "restore-in-progress", "operationId": running_id}})
  );

  // Settle durably and release the gate permit; the id is retained in the ledger.
  let effective = finish_restore_operation(
    &claimed,
    RestoreSettlement::Finished(RestoreOutcome::Err(RestoreFailure::AdmissionClosed)),
  )
  .await;
  restore_gate().settle_and_release(effective.clone());
  claimed.complete(effective);
  drop(permit);

  // A delayed duplicate of the completed id must not run a second restore.
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": running_id}),
  )
  .await;
  assert_eq!(response.status, StatusCode::CONFLICT);
  assert_eq!(
    response.json(),
    json!({"ok": false, "reason": {"kind": "duplicate-operation", "operationId": running_id}})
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
  let operation_id = new_operation_id();
  let response = post_restore(
    &fx,
    Some(&token),
    &json!({"file": "rtwiki-backup-daily", "operationId": operation_id}),
  )
  .await;
  assert_eq!(response.status, StatusCode::ACCEPTED);
  wait_for_restore_state(&operation_id, "succeeded").await;
  // A backup is a full workspace snapshot: settings are restored too.
  assert_eq!(
    setting_value(&fx.database_path(), "desktop.closeBehavior").as_deref(),
    Some("\"quit\"")
  );
}
