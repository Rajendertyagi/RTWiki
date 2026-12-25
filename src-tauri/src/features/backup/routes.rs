//! Backup HTTP routes (Phase 8) — port of
//! `src/server/routes/backup.ts`, mounted at `/api/backup`.
//!
//! All five Bun routes are live after Round B:
//!
//! | Method | Path | |
//! |---|---|---|
//! | GET | `/api/backup` | overview |
//! | GET | `/api/backup/inspect` | candidate validation |
//! | PUT | `/api/backup/settings` | schedule settings |
//! | POST | `/api/backup/run` | manual backup |
//! | POST | `/api/backup/restore` | **replaces the database, then requests shutdown** |
//!
//! `POST /restore` is the destructive one: [`restore_preflight`] applies
//! Bun's order (shutdown token → JSON body → filename), and
//! [`spawn_restore`](super::restore_service::spawn_restore) validates the
//! candidate before closing the database, swaps the files with rollback, and
//! reopens after a rolled-back failure. It runs on its own task, so a client
//! disconnect cannot cancel the swap; on success it cancels
//! `AppState::shutdown_signal` itself -- the same fire-and-forget
//! `coordinator.requestShutdown()` Bun's route performs -- and the route
//! answers 202 for the connected client, so Phase 9's shell lifecycle can
//! stop the listener and process.
//!
//! Sits behind the app-wide cross-origin guard in `http/router.rs`, so the
//! Host allowlist and the state-changing-method origin check both apply --
//! exactly as Bun's app-level guard fires before these handlers.
//!
//! OpenAPI: Bun annotates none of these routes (`routes/backup.ts` has no
//! `describeRoute`), so none is added to `ApiDoc`: they stay out of
//! `/openapi.json` and the AI tool manifest, which only derives `ai-safe`
//! operations. `POST /restore` is irreversible and must never be exposed as
//! an AI tool.
//!
//! Every handler guards on the data directory itself rather than a blanket
//! middleware, matching Bun: an empty data directory is the default test
//! instance, which must report unavailability rather than write anywhere.

use super::backup_service::{list_backups, list_pre_preset_snapshots, slot_filename};
use super::models::{BackupOutcome, BackupSlot};
use super::restore_service::{
  default_restore_deadline, inspect_backup, ledger_restore_status, live_restore_status,
  native_restore_task, restore_gate, BeginRestoreError, RealRestoreFileOps, RestoreOperation,
  RestoreOperationStatus,
};
use super::schedule::due_slots_from_settings;
use crate::core::config::SHUTDOWN_TOKEN_HEADER;
use crate::core::error::{internal_error_response, json_error, not_found_response};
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

/// Wrong-method fallback: Bun has no 405 -- an unmatched method+path falls
/// through to `app.notFound` (`app.ts:402`), the JSON not-found body.
async fn method_not_found() -> Response {
  not_found_response()
}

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
    .map(|value| value.to_str().unwrap_or(""))
    .unwrap_or("");
  if !timing_safe_equal_strings(provided, token) {
    return Err(json_error(StatusCode::FORBIDDEN, "Invalid shutdown token"));
  }
  let parsed = read_json(req).await?;
  let body = parsed.as_object();
  let filename = match body
    .and_then(|body| body.get("file"))
    .and_then(Value::as_str)
  {
    Some(filename) if !filename.is_empty() => filename.to_string(),
    _ => {
      return Err(json_error(
        StatusCode::BAD_REQUEST,
        "A backup file is required",
      ))
    }
  };
  let operation_id = match body.and_then(|body| body.get("operationId")) {
    None | Some(Value::Null) => None,
    Some(Value::String(raw)) if uuid::Uuid::parse_str(raw).is_ok() => Some(raw.clone()),
    Some(_) => {
      return Err(json_error(
        StatusCode::BAD_REQUEST,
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
      state.shutdown_signal.clone(),
      chrono::Utc::now(),
      Arc::new(RealRestoreFileOps),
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
    BeginRestoreError::RestoreStillRunning => (
      StatusCode::CONFLICT,
      "restore-in-progress",
      json!({"kind": "restore-in-progress"}),
    ),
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

/// The JSON view of one operation, shared by the status route.
fn restore_status_json(status: &RestoreOperationStatus) -> Value {
  json!({
    "operationId": status.operation_id,
    "stage": status.stage,
    "state": status.state(),
    "candidateFilename": status.candidate_filename,
    "preRestoreFilename": status.pre_restore_filename,
    "workerState": status.worker_state,
    "updatedAt": status.updated_at,
  })
}

/// `GET /api/backup/restore/status?operationId=…` (P2.1): read-only view of a
/// restore operation. The filter is optional: without it the active operation
/// (or the one recorded in the journal) is reported, never a settled one; an
/// explicit id also finds the operations settled by this process.
///
/// It deliberately reads the P1.4 journal as well as the live process: SQLite
/// may be closed for the swap, or the operation may have been interrupted by a
/// previous run, and the status must still answer.
async fn get_restore_status(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  if data_dir_unavailable(&state) {
    return unavailable();
  }
  let requested = query_first(req.uri().query(), "operationId").filter(|id| !id.is_empty());

  if let Some(status) = live_restore_status(requested.as_deref()) {
    return Json(json!({"operation": restore_status_json(&status)})).into_response();
  }

  // The control ledger is the durable record (no JSON journal).
  let data_dir = state.config.data_dir.clone();
  let requested_for_task = requested.clone();
  let status = match tokio::task::spawn_blocking(move || {
    ledger_restore_status(&data_dir, requested_for_task.as_deref())
  })
  .await
  {
    Ok(status) => status,
    Err(err) => {
      state.logger.error(
        "Restore status failed",
        &[
          ("event", json!("restore_status_failed")),
          ("detail", json!(err.to_string())),
        ],
      );
      return internal_error_response();
    }
  };
  match status {
    Some(status) => Json(json!({"operation": restore_status_json(&status)})).into_response(),
    None if requested.is_some() => (
      StatusCode::NOT_FOUND,
      Json(json!({"error": "Unknown restore operation"})),
    )
      .into_response(),
    None => Json(json!({"operation": null})).into_response(),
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
