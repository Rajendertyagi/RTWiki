//! Backup HTTP routes mounted at `/api/backup`:
//! `GET /`, `GET /inspect`, `PUT /settings`, `POST /run`, and `POST /restore`.
//!
//! `POST /restore` validates the shutdown token, JSON body, and filename via
//! [`restore_preflight`], then runs
//! [`native_restore_task`](super::restore_service::native_restore_task) on a
//! single gate-owned task. A client disconnect cannot cancel the restore; on
//! success it requests `ShutdownAction::StopServer` on
//! `AppState::shutdown_intent` and replies 202.
//!
//! Sits behind the app-wide cross-origin guard in `http/router.rs`, stays out
//! of `/openapi.json` and the AI tool manifest (`POST /restore` is
//! irreversible), and guards per-handler on an empty `data_dir` (503).

use super::backup_service::{list_backups, list_pre_preset_snapshots, slot_filename};
use super::models::{BackupOutcome, BackupSlot};
use super::restore_service::{
  admission_restore_ready, default_restore_deadline, inspect_backup, native_restore_task,
  read_restore_status_bounded, restore_gate, BeginRestoreError, RestoreOperation,
  RestoreStatusRead,
};
use super::schedule::due_slots_from_settings;
use crate::core::config::SHUTDOWN_TOKEN_HEADER;
use crate::core::error::{internal_error_response, json_error, method_not_found};
use crate::core::state::AppState;
use crate::features::settings::repo::{is_valid_backup_interval, json_integer, SettingsError};
use crate::features::settings::service as settings_service;
use crate::features::system::shutdown::timing_safe_equal_strings;
use crate::http::middleware::read_json;
use crate::http::query::query_first;
use axum::{
  body::Body,
  extract::{Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  routing::{get, post, put},
  Json, Router,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// `{error: 'Backup is unavailable'}` at 503, the empty-data-directory case
/// (`routes/backup.ts:50`).
fn unavailable() -> Response {
  json_error(StatusCode::SERVICE_UNAVAILABLE, "Backup is unavailable")
}

fn data_dir_unavailable(state: &AppState) -> bool {
  state.config.data_dir.as_os_str().is_empty()
}

// ---------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------

/// The validated request of `POST /api/backup/restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreRequest {
  pub filename: String,
  /// The client's idempotency key, when it sent one.
  pub operation_id: Option<String>,
}

/// The request-validation half of `POST /api/backup/restore`
/// (`routes/backup.ts:130-143`): constant-time shutdown-token comparison,
/// then the JSON body, then the required filename and the optional
/// `operationId` (a UUID; the server generates one when absent).
///
/// The caller must check the data directory **first** (503), as Bun's route
/// does.
fn restore_preflight_refusal(status: StatusCode, kind: &str, message: &str) -> Response {
  (
    status,
    Json(json!({
      "ok": false,
      "error": message,
      "reason": {"kind": kind, "message": message}
    })),
  )
    .into_response()
}

// The `Err` variant is the HTTP response returned to the client; boxing it
// would ripple through every route's `?` without a real cost saving.
#[allow(clippy::result_large_err)]
pub async fn restore_preflight(
  req: Request<Body>,
  token: &str,
) -> std::result::Result<RestoreRequest, Response> {
  let provided = req
    .headers()
    .get(SHUTDOWN_TOKEN_HEADER)
    .and_then(|value| value.to_str().ok())
    .unwrap_or("");
  if !timing_safe_equal_strings(provided, token) {
    return Err(restore_preflight_refusal(
      StatusCode::FORBIDDEN,
      "invalid-shutdown-token",
      "Invalid shutdown token",
    ));
  }
  let parsed = match read_json(req).await {
    Ok(value) => value,
    Err(err_resp) => {
      let status = err_resp.status();
      let message = axum::body::to_bytes(err_resp.into_body(), 4096)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "Request body must be a JSON object".to_string());
      return Err(restore_preflight_refusal(status, "invalid-request", &message));
    }
  };
  let body = parsed.as_object();
  let filename = match body
    .and_then(|body| body.get("file"))
    .and_then(Value::as_str)
  {
    Some(filename) if !filename.is_empty() => filename.to_string(),
    _ => {
      return Err(restore_preflight_refusal(
        StatusCode::BAD_REQUEST,
        "invalid-request",
        "A backup file is required",
      ))
    }
  };
  let operation_id = match body.and_then(|body| body.get("operationId")) {
    None | Some(Value::Null) => None,
    Some(Value::String(raw)) if uuid::Uuid::parse_str(raw).is_ok() => Some(raw.clone()),
    Some(_) => {
      return Err(restore_preflight_refusal(
        StatusCode::BAD_REQUEST,
        "invalid-request",
        "operationId must be a UUID",
      ))
    }
  };
  Ok(RestoreRequest {
    filename,
    operation_id,
  })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/backup` (`routes/backup.ts:52-61`): current slot files plus
/// the schedule, for the settings panel.
async fn get_backup(State(state): State<Arc<AppState>>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let settings = match settings_service::read_backup_settings(&state.db).await {
    Ok(settings) => settings,
    Err(err) => {
      state.logger.error(
        "Backup overview failed",
        &[
          ("event", json!("backup_overview_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      return internal_error_response();
    }
  };
  // The same due set the previous `due_slots` round-trip produced: that
  // helper read exactly these settings and ran this same pure arithmetic,
  // so the second database read bought nothing.
  let due = due_slots_from_settings(&settings, chrono::Utc::now());
  // Both listings are synchronous `std::fs` walks; one blocking job keeps
  // them off the Tokio async workers.
  let listings = {
    let data_dir = state.config.data_dir.clone();
    tokio::task::spawn_blocking(move || {
      (
        list_backups(&data_dir),
        // The pre-preset timetable snapshots sit in the same directory and
        // are accepted by the inspect/restore routes; listed here so a
        // recovery UI can offer them. Additive field, ignored by clients
        // that predate it.
        list_pre_preset_snapshots(&data_dir),
      )
    })
    .await
  };
  let (backups, pre_preset) = match listings {
    Ok(listings) => listings,
    Err(err) => {
      state.logger.error(
        "Backup overview listing failed",
        &[
          ("event", json!("backup_overview_listing_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      return internal_error_response();
    }
  };
  let mut filenames = Map::new();
  for slot in BackupSlot::all() {
    filenames.insert(
      slot.as_str().to_string(),
      Value::String(slot_filename(slot)),
    );
  }
  Json(json!({
    "backups": backups.iter().map(|file| file.to_json()).collect::<Vec<_>>(),
    "settings": settings.to_json(),
    "due": due.iter().map(|slot| slot.as_str()).collect::<Vec<_>>(),
    "filenames": Value::Object(filenames),
    "prePreset": pre_preset.iter().map(|file| file.to_json()).collect::<Vec<_>>(),
  }))
  .into_response()
}

/// `GET /api/backup/inspect` (`routes/backup.ts:63-69`): the user's
/// confirmation dialog needs the verdict, date and size up front.
async fn inspect_backup_route(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let filename = query_first(req.uri().query(), "file").unwrap_or_default();
  if filename.is_empty() {
    return json_error(StatusCode::BAD_REQUEST, "A backup file is required");
  }
  // Whole-candidate validation (`integrity_check` + `foreign_key_check`) can
  // run for minutes on a multi-GB backup: keep it off the Tokio workers.
  let data_dir = state.config.data_dir.clone();
  let logger = state.logger.clone();
  match tokio::task::spawn_blocking(move || inspect_backup(&data_dir, &filename, logger.as_ref()))
    .await
  {
    Ok(outcome) => Json(outcome.to_json()).into_response(),
    Err(err) => {
      state.logger.error(
        "Backup inspect task failed",
        &[
          ("event", json!("backup_inspect_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      internal_error_response()
    }
  }
}

/// `PUT /api/backup/settings` (`routes/backup.ts:71-101`): which periods
/// run and how often. Intervals are validated here; each supplied field
/// merges into the current schedule and the whole result is written.
async fn put_backup_settings(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let parsed = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let Some(body) = parsed.as_object() else {
    return json_error(StatusCode::BAD_REQUEST, "Invalid settings");
  };
  let Some(raw_slots) = body.get("slots").and_then(Value::as_object) else {
    return json_error(StatusCode::BAD_REQUEST, "Invalid settings");
  };

  // Parse what the client asked for (pure), then let one DB closure read,
  // merge, validate and write: two concurrent PUTs can no longer interleave
  // between the read and the write and lose an update.
  let mut updates = Vec::new();
  for (slot_name, raw) in raw_slots {
    let Some(slot) = BackupSlot::parse(slot_name) else {
      continue;
    };
    let Some(raw) = raw.as_object() else {
      continue;
    };
    if let Some(interval) = raw.get("intervalHours") {
      if !is_valid_backup_interval(interval) {
        return json_error(
          StatusCode::BAD_REQUEST,
          &format!("Invalid interval for {}", slot.as_str()),
        );
      }
    }
    updates.push(settings_service::BackupSlotUpdate {
      slot: slot.as_str().to_string(),
      enabled: raw.get("enabled").and_then(Value::as_bool),
      interval_hours: raw.get("intervalHours").and_then(json_integer),
    });
  }

  match settings_service::merge_backup_settings(&state.db, updates).await {
    Ok(settings) => Json(settings.to_json()).into_response(),
    // A rejected value keeps Bun's 400 carrying the message.
    Err(SettingsError::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
    // A database failure is not the client's fault: the generic 500 body,
    // with the typed detail going to the log only.
    Err(SettingsError::Database(err)) => {
      state.logger.error(
        "Backup settings write failed",
        &[
          ("event", json!("backup_settings_write_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      internal_error_response()
    }
  }
}

/// `POST /api/backup/run` (`routes/backup.ts:103-121`): "back up now" for
/// one period.
///
/// Deliberately does **not** stamp `lastRunAt`: Bun's route takes the backup
/// only, so the slot stays due and the schedule's own run will still happen.
async fn post_run(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let parsed = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let slot = parsed
    .as_object()
    .and_then(|body| body.get("slot"))
    .and_then(Value::as_str)
    .and_then(BackupSlot::parse);
  let Some(slot) = slot else {
    return json_error(StatusCode::BAD_REQUEST, "Unknown backup period");
  };

  match super::backup_service::run_backup(
    Arc::clone(&state.db),
    state.config.data_dir.clone(),
    slot,
    Arc::clone(&state.logger),
  )
  .await
  {
    Err(err) => {
      state.logger.error(
        "Manual backup failed",
        &[
          ("event", json!("backup_run_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      internal_error_response()
    }
    Ok(BackupOutcome::Ok {
      slot, byte_size, ..
    }) => Json(json!({
      "ok": true,
      "slot": slot.as_str(),
      "byteSize": byte_size,
    }))
    .into_response(),
    Ok(BackupOutcome::Err { reason, .. }) => {
      state.logger.warn(
        "Manual backup failed",
        &[
          ("event", json!("backup_manual_failed")),
          ("slot", json!(slot.as_str())),
          ("reason", json!(reason.as_str())),
        ],
      );
      (
        StatusCode::CONFLICT,
        Json(json!({"ok": false, "reason": reason.as_str()})),
      )
        .into_response()
    }
  }
}

/// `POST /api/backup/restore` (`routes/backup.ts:130-161`): replace the
/// database from a backup, then stop.
///
/// Token-gated for the same reason the shutdown route is: the wiki the user
/// is looking at is about to be replaced. The token is fetched by the client
/// from `/api/shutdown/token`, which the origin check already protects.
/// Since P2.1 this starts one operation and answers 202 with its id; an
/// overlapping restore, a repeated operation id or a closed admission is
/// refused with 409 instead of being queued.
async fn post_restore(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let request = match restore_preflight(req, &state.shutdown_token).await {
    Ok(request) => request,
    Err(response) => return response,
  };

  // Slot-first registration from the route: `try_lock` (never queued), then
  // spawn the one restore task and store its handle under `GateState` with no
  // `.await` in between. Refusals happen before acceptance; a client
  // disconnect after durable acceptance drops only `rx`, and the task
  // continues to verified settlement (`NF-1`, `NEW-1`, `R10-C1`).
  let mut slot = match restore_gate().handle_slot().try_lock() {
    Ok(slot) => slot,
    Err(_) => return begin_restore_refusal(&state, &BeginRestoreError::RestoreStillRunning),
  };
  if let Some(handle) = slot.as_ref() {
    if restore_gate().is_slot_handle_reapable(handle) {
      *slot = None;
    } else {
      return begin_restore_refusal(&state, &BeginRestoreError::RestoreStillRunning);
    }
  }
  let operation_id = request
    .operation_id
    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
  let operation = RestoreOperation::with_id(state.config.data_dir.clone(), operation_id.clone());
  let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
  let registered = restore_gate().spawn_registered_restore(&mut slot, || {
    tokio::spawn(native_restore_task(
      state.db.clone(),
      state.config.data_dir.clone(),
      request.filename,
      state.logger.clone(),
      state.shutdown_intent.clone(),
      chrono::Utc::now(),
      Arc::clone(&state.restore_file_ops),
      default_restore_deadline(),
      std::time::Duration::from_millis(crate::core::config::RESTORE_BACKUP_RETRY_BUDGET_MS),
      operation,
      reply_tx,
    ))
  });
  drop(slot);
  if let Err(refused) = registered {
    let error = if refused.admission == super::restore_service::RestoreAdmission::Stopped {
      BeginRestoreError::AdmissionClosed
    } else {
      BeginRestoreError::RestoreStillRunning
    };
    return begin_restore_refusal(&state, &error);
  }
  let operation_id = match reply_rx.await {
    Ok(Ok(operation_id)) => operation_id,
    Ok(Err(error)) => return begin_restore_refusal(&state, &error),
    Err(_) => {
      return begin_restore_refusal(
        &state,
        &BeginRestoreError::AcceptanceUnknown { operation_id },
      );
    }
  };
  state.logger.info(
    "Restore accepted",
    &[
      ("event", json!("restore_accepted")),
      ("operationId", json!(operation_id)),
    ],
  );
  (
    StatusCode::ACCEPTED,
    Json(json!({
      "ok": true,
      "operationId": operation_id,
      "stage": "accepted",
      "state": "starting",
    })),
  )
    .into_response()
}

/// The refusal body for a restore that was not accepted. An unusable
/// candidate filename is a client error (400); every other refusal is the
/// 409 conflict Bun's contract uses.
fn begin_restore_refusal(state: &AppState, error: &BeginRestoreError) -> Response {
  let (status, kind, reason) = match error {
    BeginRestoreError::Overlapping { operation_id } => (
      StatusCode::CONFLICT,
      "restore-in-progress",
      json!({"kind": "restore-in-progress", "operationId": operation_id}),
    ),
    BeginRestoreError::Duplicate { operation_id } => (
      StatusCode::CONFLICT,
      "duplicate-operation",
      json!({"kind": "duplicate-operation", "operationId": operation_id}),
    ),
    BeginRestoreError::AdmissionClosed => (
      StatusCode::CONFLICT,
      "admission-closed",
      json!({"kind": "admission-closed"}),
    ),
    // A live restore task's handle already occupies the gate's handle slot:
    // refused immediately, nothing spawned, restores never queue (`NF-1`).
    BeginRestoreError::RestoreStillRunning => {
      let reason =
        if let Some(operation_id) = super::restore_service::restore_gate().active_operation_id() {
          json!({"kind": "restore-in-progress", "operationId": operation_id})
        } else {
          json!({"kind": "restore-in-progress"})
        };
      (StatusCode::CONFLICT, "restore-in-progress", reason)
    }
    BeginRestoreError::InvalidCandidate { filename } => (
      StatusCode::BAD_REQUEST,
      "invalid-candidate",
      json!({"kind": "invalid-candidate", "filename": filename}),
    ),
    // The completed-operation record is unusable: a delayed duplicate cannot
    // be ruled out, so no restore is admitted until RTWiki is restarted.
    BeginRestoreError::HistoryUnavailable { .. } => (
      StatusCode::CONFLICT,
      "restore-history-unavailable",
      json!({"kind": "restore-history-unavailable"}),
    ),
    // The acceptance reply channel closed before confirming refusal or 202:
    // durable acceptance may already have committed (`H3`), so never misreport
    // this as a 409 non-acceptance refusal.
    BeginRestoreError::AcceptanceUnknown { operation_id } => (
      StatusCode::SERVICE_UNAVAILABLE,
      "acceptance-unknown",
      json!({"kind": "acceptance-unknown", "operationId": operation_id}),
    ),
  };
  state.logger.warn(
    "Restore refused",
    &[("event", json!("restore_refused")), ("kind", json!(kind))],
  );
  (status, Json(json!({"ok": false, "reason": reason}))).into_response()
}

/// `GET /api/backup/restore/status?operationId=...`: read-only restore status.
async fn get_restore_status(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let requested = query_first(req.uri().query(), "operationId");
  let state_for_ready = state.clone();
  let read = read_restore_status_bounded(
    &state.config.data_dir,
    requested.as_deref(),
    move || {
      admission_restore_ready(
        &state_for_ready.config.data_dir,
        &state_for_ready.db,
        state_for_ready.shutdown_intent.is_requested()
          || state_for_ready.shutdown_signal.is_cancelled(),
      )
    },
    None,
  )
  .await;
  match read {
    RestoreStatusRead::Found { operation, restore_ready } => (
      StatusCode::OK,
      Json(json!({ "operation": operation, "restoreReady": restore_ready, "bootId": state.boot_id })),
    )
      .into_response(),
    RestoreStatusRead::NotFound { restore_ready } if requested.is_some() => (
      StatusCode::NOT_FOUND,
      Json(json!({ "error": "Unknown restore operation", "restoreReady": restore_ready, "bootId": state.boot_id })),
    )
      .into_response(),
    RestoreStatusRead::NotFound { restore_ready } => (
      StatusCode::OK,
      Json(json!({ "operation": null, "restoreReady": restore_ready, "bootId": state.boot_id })),
    )
      .into_response(),
    RestoreStatusRead::Unavailable { detail } => (
      StatusCode::SERVICE_UNAVAILABLE,
      Json(json!({ "error": "Restore status is unavailable", "detail": detail })),
    )
      .into_response(),
  }
}

/// The backup router (`app.route('/api/backup', …)`, `app.ts:296-305`).
pub fn backup_router() -> Router<Arc<AppState>> {
  Router::new()
    .route("/", get(get_backup).fallback(method_not_found))
    .route(
      "/inspect",
      get(inspect_backup_route).fallback(method_not_found),
    )
    .route(
      "/settings",
      put(put_backup_settings).fallback(method_not_found),
    )
    .route("/run", post(post_run).fallback(method_not_found))
    .route("/restore", post(post_restore).fallback(method_not_found))
    .route(
      "/restore/status",
      get(get_restore_status).fallback(method_not_found),
    )
}

#[cfg(test)]
mod tests {
  use crate::features::backup::models::path_for_json;
  use std::path::Path;

  #[test]
  fn paths_in_json_use_forward_slashes() {
    assert_eq!(
      path_for_json(Path::new("C:\\app\\data\\backups\\x")),
      "C:/app/data/backups/x"
    );
  }
}
