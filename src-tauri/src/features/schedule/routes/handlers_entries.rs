//! Schedule entry and reminder handlers (`/api/schedule/entries`,
//! `/api/schedule/reminders`).

use super::super::service;
use super::parse::{parse_reminder, parse_schedule_entry};
use super::validation::{schedule_error_response, validation_error};
use crate::core::error::{json_error, ApiErrorCode};
use crate::core::state::AppState;
use crate::http::middleware::read_json;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use std::sync::Arc;

/// `GET /api/schedule/entries` (`schedule.ts:25-40`).
#[utoipa::path(
  get,
  path = "/api/schedule/entries",
  operation_id = "getApiScheduleEntries",
  tags = ["ai-safe"],
  summary = "List schedule entries",
  responses(
    (status = 200, description = "Schedule entries"),
  )
)]
pub(crate) async fn list_entries(State(state): State<Arc<AppState>>) -> Response {
  match service::list_schedule_entries(&state.db).await {
    Ok(entries) => Json(serde_json::json!({"entries": entries})).into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `POST /api/schedule/entries` (`schedule.ts:42-59`).
pub(crate) async fn create_entry(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_schedule_entry(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_schedule_entry(&state.db, input).await {
    Ok(entry) => (
      StatusCode::CREATED,
      Json(serde_json::json!({"entry": entry})),
    )
      .into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `GET /api/schedule/entries/{id}` (`schedule.ts:61-78`).
#[utoipa::path(
  get,
  path = "/api/schedule/entries/{id}",
  operation_id = "getApiScheduleEntriesById",
  tags = ["ai-safe"],
  summary = "Get a schedule entry by id",
  params(
    ("id" = String, Path),
  ),
  responses(
    (status = 200, description = "Schedule entry"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_schedule_entry(&state.db, &id).await {
    Ok(Some(entry)) => Json(serde_json::json!({"entry": entry})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Entry not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `PATCH /api/schedule/entries/{id}` (`schedule.ts:80-98`).
pub(crate) async fn update_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_schedule_entry(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_schedule_entry(&state.db, &id, input).await {
    Ok(Some(entry)) => Json(serde_json::json!({"entry": entry})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Entry not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `DELETE /api/schedule/entries/{id}` (`schedule.ts:100-109`).
pub(crate) async fn delete_entry(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_schedule_entry(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Entry not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `GET /api/schedule/reminders` (`schedule.ts:112-127`).
#[utoipa::path(
  get,
  path = "/api/schedule/reminders",
  operation_id = "getApiScheduleReminders",
  tags = ["ai-safe"],
  summary = "List reminders",
  responses(
    (status = 200, description = "Reminders"),
  )
)]
pub(crate) async fn list_reminders(State(state): State<Arc<AppState>>) -> Response {
  match service::list_reminders(&state.db).await {
    Ok(reminders) => Json(serde_json::json!({"reminders": reminders})).into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `POST /api/schedule/reminders` (`schedule.ts:129-146`).
pub(crate) async fn create_reminder(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_reminder(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::create_reminder(&state.db, input).await {
    Ok(reminder) => (
      StatusCode::CREATED,
      Json(serde_json::json!({"reminder": reminder})),
    )
      .into_response(),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `GET /api/schedule/reminders/{id}` (`schedule.ts:148-165`).
#[utoipa::path(
  get,
  path = "/api/schedule/reminders/{id}",
  operation_id = "getApiScheduleRemindersById",
  tags = ["ai-safe"],
  summary = "Get a reminder by id",
  params(
    ("id" = String, Path),
  ),
  responses(
    (status = 200, description = "Reminder"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_reminder(&state.db, &id).await {
    Ok(Some(reminder)) => Json(serde_json::json!({"reminder": reminder})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Reminder not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `PATCH /api/schedule/reminders/{id}` (`schedule.ts:167-185`).
pub(crate) async fn update_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  let body = match read_json(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let input = match parse_reminder(&body) {
    Ok(input) => input,
    Err(message) => return validation_error(&message),
  };
  match service::update_reminder(&state.db, &id, input).await {
    Ok(Some(reminder)) => Json(serde_json::json!({"reminder": reminder})).into_response(),
    Ok(None) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Reminder not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}

/// `DELETE /api/schedule/reminders/{id}` (`schedule.ts:187-196`).
pub(crate) async fn delete_reminder(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::delete_reminder(&state.db, &id).await {
    Ok(true) => Json(serde_json::json!({"ok": true})).into_response(),
    Ok(false) => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Reminder not found",
    ),
    Err(err) => schedule_error_response(&err, &state.logger),
  }
}
