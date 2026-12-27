use super::*;
use axum::http::Method;

use rtwiki_lib::features::backup::restore_service::{
  disable_restores, read_restore_status_bounded, restore_gate, ControlLedger, LedgerStage,
  RestoreOperationRecord, RestoreOperationStatus, RestoreStage, RestoreStatusRead,
};
use serde_json::Value;
use std::path::Path;

fn new_id() -> String {
  uuid::Uuid::new_v4().to_string()
}

async fn get_status(fx: &Fixture, operation_id: Option<&str>) -> HttpResponse {
  let path = match operation_id {
    Some(id) => format!("/api/backup/restore/status?operationId={id}"),
    None => "/api/backup/restore/status".to_string(),
  };
  send(&fx.router, Method::GET, &url(&path), None, None, "").await
}

fn seed_terminal_record(
  data_dir: &Path,
  stage: LedgerStage,
  detail: Option<&str>,
) -> RestoreOperationRecord {
  let id = new_id();
  let now = "2026-01-01T00:00:00.000Z";
  let mut rec = RestoreOperationRecord::accepted(
    id.clone(),
    "orig-gen".into(),
    "restored-gen".into(),
    Some("rtwiki-backup-daily.sqlite".into()),
    Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".into()),
    now,
  );
  rec.stage = stage;
  rec.detail = detail.map(str::to_string);
  rec.updated_at = "2026-01-01T00:00:01.000Z".into();
  match stage {
    LedgerStage::Succeeded => {
      rec.phase = rtwiki_lib::features::backup::restore_service::ExecutionPhase::Verifying;
      rec.preserved_filename =
        Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".into());
      rec.preserved_sha256 = Some("00".repeat(32));
      rec.preserved_size = Some(1);
    }
    LedgerStage::Failed => {
      rec.phase = rtwiki_lib::features::backup::restore_service::ExecutionPhase::Accepted;
    }
    LedgerStage::NeedsRecovery => {
      rec.phase = rtwiki_lib::features::backup::restore_service::ExecutionPhase::Restoring;
      rec.preserved_filename =
        Some("rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite".into());
      rec.preserved_sha256 = Some("00".repeat(32));
      rec.preserved_size = Some(1);
    }
    _ => {}
  }
  ControlLedger::open(data_dir)
    .expect("open")
    .record_accepted(&rec)
    .expect("record accepted");
  rec
}

fn mk_status(id: &str, stage: RestoreStage, detail: Option<&str>) -> RestoreOperationStatus {
  RestoreOperationStatus {
    operation_id: id.to_string(),
    stage,
    candidate_filename: Some("rtwiki-backup-daily.sqlite".into()),
    pre_restore_filename: Some("rtwiki.pre-restore-old.sqlite".into()),
    worker_state: rtwiki_lib::features::backup::restore_service::JournalWorkerState::Unknown,
    updated_at: Some("2026-01-01T00:00:01.000Z".into()),
    detail: detail.map(str::to_string),
    settlement: None,
  }
}

#[tokio::test]
async fn status_by_id_returns_durable_terminal_records_and_unknown_404() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let ok = seed_terminal_record(&fx.state.config.data_dir, LedgerStage::Succeeded, None);
  let failed = seed_terminal_record(
    &fx.state.config.data_dir,
    LedgerStage::Failed,
    Some("restore failed detail"),
  );

  for (id, expected_stage, expected_state, expected_detail, expected_ready) in [
    (
      ok.operation_id.as_str(),
      "succeeded",
      "succeeded",
      None,
      true,
    ),
    (
      failed.operation_id.as_str(),
      "failed",
      "failed",
      Some("restore failed detail"),
      true,
    ),
  ] {
    let res = get_status(&fx, Some(id)).await;
    assert_eq!(res.status, StatusCode::OK, "{id}: {}", res.body);
    let op = &res.json()["operation"];
    assert_eq!(op["operationId"], id);
    assert_eq!(op["stage"], expected_stage);
    assert_eq!(op["state"], expected_state);
    assert_eq!(
      op["detail"],
      expected_detail.map(Value::from).unwrap_or(Value::Null)
    );
    assert!(op.get("settlement").is_none(), "settlement leaked: {op}");
    assert!(op["workerState"].is_string());
    assert!(res.json()["bootId"].is_string());
    assert_eq!(res.json()["restoreReady"], expected_ready);
  }

  let fx2 = make_fixture();
  let needs = seed_terminal_record(
    &fx2.state.config.data_dir,
    LedgerStage::NeedsRecovery,
    Some("recovery detail"),
  );
  let needs_res = get_status(&fx2, Some(&needs.operation_id)).await;
  assert_eq!(needs_res.status, StatusCode::OK);
  let needs_op = &needs_res.json()["operation"];
  assert_eq!(needs_op["stage"], "needs_recovery");
  assert_eq!(needs_op["state"], "needs_recovery");
  assert_eq!(needs_op["detail"], "recovery detail");
  assert_eq!(needs_res.json()["restoreReady"], false);
  assert!(needs_res.json()["bootId"].is_string());

  let missing = get_status(&fx, Some("00000000-0000-4000-8000-000000000000")).await;
  assert_eq!(missing.status, StatusCode::NOT_FOUND);
  assert_eq!(missing.json()["error"], "Unknown restore operation");
  assert!(missing.json()["bootId"].is_string());
  assert_eq!(missing.json()["restoreReady"], true);

  let empty_id = get_status(&fx, Some("")).await;
  assert_eq!(empty_id.status, StatusCode::NOT_FOUND);
  assert_eq!(empty_id.json()["error"], "Unknown restore operation");
  assert!(empty_id.json()["bootId"].is_string());
  assert_eq!(empty_id.json()["restoreReady"], false);
}

#[tokio::test]
async fn status_no_id_returns_null_for_absent_and_settled_ledgers() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let absent = get_status(&fx, None).await;
  assert_eq!(absent.status, StatusCode::OK);
  assert_eq!(absent.json()["operation"], Value::Null);
  assert_eq!(absent.json()["restoreReady"], true);
  assert!(absent.json()["bootId"].is_string());

  seed_terminal_record(&fx.state.config.data_dir, LedgerStage::Succeeded, None);
  let settled_ok = get_status(&fx, None).await;
  assert_eq!(settled_ok.json()["operation"], Value::Null);
  assert_eq!(settled_ok.json()["restoreReady"], true);

  let _ = seed_terminal_record(&fx.state.config.data_dir, LedgerStage::Failed, Some("x"));
  let settled_failed = get_status(&fx, None).await;
  assert_eq!(settled_failed.json()["operation"], Value::Null);
  assert_eq!(settled_failed.json()["restoreReady"], true);
}

#[tokio::test]
async fn restore_ready_false_for_unresolved_history_failure_closed_worker_and_shutdown_intent() {
  let _guard = test_guard().await;
  let fx = make_fixture();

  let unresolved = seed_terminal_record(
    &fx.state.config.data_dir,
    LedgerStage::NeedsRecovery,
    Some("needs recovery"),
  );
  let res = get_status(&fx, None).await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    res.json()["operation"]["operationId"],
    unresolved.operation_id
  );
  assert_eq!(res.json()["restoreReady"], false);

  let fx2 = make_fixture();
  let settled = seed_terminal_record(&fx2.state.config.data_dir, LedgerStage::Succeeded, None);
  let before = get_status(&fx2, Some(&settled.operation_id)).await;
  assert_eq!(before.json()["restoreReady"], true);
  disable_restores(&fx2.state.config.data_dir, "corrupt history".to_string());
  let res2 = get_status(&fx2, Some(&settled.operation_id)).await;
  assert_eq!(res2.status, StatusCode::OK);
  assert_eq!(res2.json()["restoreReady"], false);

  let fx4 = make_fixture();
  fx4.worker.begin_shutdown();
  let res4 = get_status(&fx4, None).await;
  assert_eq!(res4.status, StatusCode::OK);
  assert_eq!(res4.json()["restoreReady"], false);

  let fx5 = make_fixture();
  let before5 = get_status(&fx5, None).await;
  assert_eq!(before5.json()["restoreReady"], true);
  let _ = fx5
    .state
    .shutdown_intent
    .request(rtwiki_lib::core::state::ShutdownAction::StopServer);
  let res5 = get_status(&fx5, None).await;
  assert_eq!(res5.status, StatusCode::OK);
  assert_eq!(res5.json()["restoreReady"], false);
}

#[tokio::test]
async fn fallback_terminal_match_returns_latched_status() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let ledger_path = fx.state.config.data_dir.join("restore-control.sqlite");
  std::fs::write(&ledger_path, b"not a sqlite database").expect("corrupt");
  let terminal = mk_status("op-term", RestoreStage::Succeeded, None);
  let read = read_restore_status_bounded(
    &fx.state.config.data_dir,
    Some("op-term"),
    || true,
    Some(
      rtwiki_lib::features::backup::restore_service::RestoreOperationWireStatus::from(&terminal),
    ),
  )
  .await;
  match read {
    RestoreStatusRead::Found {
      operation,
      restore_ready,
    } => {
      assert_eq!(operation.operation_id, "op-term");
      assert!(
        !restore_ready,
        "terminal latch must force restoreReady false"
      );
    }
    other => panic!("expected Found, got {other:?}"),
  }
}

#[tokio::test]
async fn corrupt_ledger_returns_503_for_status() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  std::fs::write(
    fx.state.config.data_dir.join("restore-control.sqlite"),
    b"not a sqlite database",
  )
  .unwrap();

  let no_id = get_status(&fx, None).await;
  assert_eq!(no_id.status, StatusCode::SERVICE_UNAVAILABLE);
  assert_eq!(no_id.json()["error"], "Restore status is unavailable");
  assert!(no_id.json()["detail"].is_string());

  let by_id = get_status(&fx, Some("00000000-0000-4000-8000-000000000000")).await;
  assert_eq!(by_id.status, StatusCode::SERVICE_UNAVAILABLE);
  assert_eq!(by_id.json()["error"], "Restore status is unavailable");
  assert!(by_id.json()["detail"].is_string());
}

#[tokio::test]
async fn active_live_operation_returns_200_even_when_ledger_is_unreadable() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  std::fs::write(
    fx.state.config.data_dir.join("restore-control.sqlite"),
    b"not a sqlite database",
  )
  .unwrap();

  let running_id = new_id();
  let claimed = rtwiki_lib::features::backup::RestoreOperation::with_id(
    fx.state.config.data_dir.clone(),
    running_id.clone(),
  );
  let permit = restore_gate()
    .try_acquire(fx.worker.clone(), std::sync::Arc::clone(&claimed))
    .expect("claim gate");

  let no_id = get_status(&fx, None).await;
  assert_eq!(no_id.status, StatusCode::OK);
  assert_eq!(no_id.json()["operation"]["operationId"], running_id);
  assert!(no_id.json()["bootId"].is_string());

  let by_id = get_status(&fx, Some(&running_id)).await;
  assert_eq!(by_id.status, StatusCode::OK);
  assert_eq!(by_id.json()["operation"]["operationId"], running_id);
  assert_eq!(by_id.json()["restoreReady"], false);

  restore_gate().release_to_idle(None, Some(&claimed));
  drop(permit);
}

#[tokio::test]
async fn restore_preflight_returns_normalized_refusals() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  let endpoint = "/api/backup/restore";

  let bad_token = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("application/json"),
    Some("bad-token"),
    r#"{"file":"x.sqlite"}"#,
  )
  .await;
  assert_eq!(bad_token.status, StatusCode::FORBIDDEN);
  assert_eq!(bad_token.json()["ok"], false);
  assert_eq!(bad_token.json()["reason"]["kind"], "invalid-shutdown-token");

  let bad_json = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("application/json"),
    Some(&fx.state.shutdown_token),
    "{",
  )
  .await;
  assert_eq!(bad_json.status, StatusCode::BAD_REQUEST);
  assert_eq!(bad_json.json()["ok"], false);
  assert_eq!(bad_json.json()["reason"]["kind"], "invalid-request");

  let missing_file = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("application/json"),
    Some(&fx.state.shutdown_token),
    r#"{}"#,
  )
  .await;
  assert_eq!(missing_file.status, StatusCode::BAD_REQUEST);
  assert_eq!(missing_file.json()["ok"], false);
  assert_eq!(missing_file.json()["reason"]["kind"], "invalid-request");

  let bad_uuid = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("application/json"),
    Some(&fx.state.shutdown_token),
    r#"{"file":"rtwiki-backup-daily.sqlite","operationId":"not-a-uuid"}"#,
  )
  .await;
  assert_eq!(bad_uuid.status, StatusCode::BAD_REQUEST);
  assert_eq!(bad_uuid.json()["ok"], false);
  assert_eq!(bad_uuid.json()["reason"]["kind"], "invalid-request");

  let wrong_media_type = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("text/plain"),
    Some(&fx.state.shutdown_token),
    r#"{"file":"rtwiki-backup-daily.sqlite"}"#,
  )
  .await;
  assert_eq!(wrong_media_type.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(wrong_media_type.json()["ok"], false);
  assert_eq!(wrong_media_type.json()["reason"]["kind"], "invalid-request");
  assert_eq!(
    wrong_media_type.json()["reason"]["message"],
    "Content-Type must be application/json"
  );

  let oversized_body = format!(
    r#"{{"file":"rtwiki-backup-daily.sqlite","pad":"{}"}}"#,
    "a".repeat(rtwiki_lib::core::config::MAX_SCHEDULE_JSON_BODY_BYTES + 1)
  );
  let too_large = send(
    &fx.router,
    Method::POST,
    &url(endpoint),
    Some("application/json"),
    Some(&fx.state.shutdown_token),
    &oversized_body,
  )
  .await;
  assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE);
  assert_eq!(too_large.json()["ok"], false);
  assert_eq!(too_large.json()["reason"]["kind"], "invalid-request");
  assert_eq!(
    too_large.json()["reason"]["message"],
    "Request body too large"
  );

  // None of the preflight refusals may leave a pending restore operation behind.
  let status = send(
    &fx.router,
    Method::GET,
    &url("/api/backup/restore/status"),
    None,
    None,
    "",
  )
  .await;
  assert_eq!(status.status, StatusCode::OK);
  assert!(status.json()["operation"].is_null());
}
