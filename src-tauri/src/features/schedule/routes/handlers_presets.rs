//! Schedule preset handlers (`/api/schedule/presets`) — all
//! undocumented in Bun; never annotated.

use super::super::models::PresetApplyMode;
use super::super::service;
use super::parse::{parse_apply_preset, parse_create_preset, parse_update_preset};
use super::validation::{schedule_error_response, validation_error};
use crate::core::error::{json_error, json_error_with_code, ApiErrorCode};
use crate::core::state::AppState;
use crate::http::middleware::read_json;
use crate::http::query::query_first;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use serde_json::json;
use std::sync::Arc;

/// `GET /api/schedule/presets` (`schedule-presets.ts:20-27`).
pub(crate) async fn list_presets(State(state): State<Arc<AppState>>) -> Response {
  match service::list_presets(&state.db).await {
    Ok(presets) => Json(serde_json::json!({"presets": presets})).into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `POST /api/schedule/presets` (`schedule-presets.ts:29-46`).
pub(crate) async fn create_preset(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (name, data) = match parse_create_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::create_preset(&state.db, name, data).await {
    Ok(preset) => (
      StatusCode::CREATED,
      Json(serde_json::json!({"preset": preset})),
    )
      .into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `PATCH /api/schedule/presets/{id}` (`schedule-presets.ts:48-66`).
pub(crate) async fn update_preset(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (name, data) = match parse_update_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  match service::update_preset(&state.db, &id, name, data).await {
    Ok(Some(preset)) => Json(serde_json::json!({"preset": preset})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Preset not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `DELETE /api/schedule/presets/{id}` (`schedule-presets.ts:68-77`).
pub(crate) async fn delete_preset(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_preset(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Preset not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `POST /api/schedule/presets/apply` (`schedule-presets.ts:80-109`):
/// `replace` requires `?confirm=permanent` before anything is
/// deleted; the apply itself is the service's single transaction.
pub(crate) async fn apply_preset(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let (source, mode) = match parse_apply_preset(&body) {
    Ok(parsed) => parsed,
    Err(message) => return validation_error(&message),
  };
  if mode == PresetApplyMode::Replace
    && query_first(query.as_deref(), "confirm").as_deref() != Some("permanent")
  {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Replacing the timetable requires confirmation",
      ApiErrorCode::ConfirmationRequired,
    );
  }
  match service::apply_preset(&state.db, &state.config.data_dir, source, mode).await {
    Ok(snapshot) => {
      if let Some(path) = snapshot {
        // The snapshot is restorable through the existing backup
        // inspect/restore routes by filename. Only the filename is logged:
        // the backups directory carries the user's name (SECURITY.md §10).
        state.logger.info(
          "Timetable snapshot written before replacing the preset",
          &[
            ("event", json!("schedule_preset_snapshot")),
            (
              "snapshot",
              json!(path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()),
            ),
          ],
        );
      }
      Json(serde_json::json!({"ok": true})).into_response()
    }
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}
