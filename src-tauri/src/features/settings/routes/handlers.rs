//! The eight `/api/settings` handlers: four ai-safe reads and the
//! undocumented writes.

use super::super::repo::{
  is_close_behavior, is_valid_color_scheme, is_valid_theme_id, is_valid_user_port, json_integer,
  SettingsError,
};
use super::super::service;
use super::body::{body_object, read_settings_body, validation_error};
use super::themes::list_themes;
use crate::core::config::{AI_TOOL_GROUPS, DEFAULT_PORT};
use crate::core::error::internal_error_response;
use crate::core::logging::SharedLogger;
use crate::core::state::AppState;
use axum::{
  body::Body,
  extract::{Request, State},
  response::{IntoResponse, Response},
  Json,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// The one answer for a settings failure: Bun's writers throw plain
/// `Error`s and the route catch-all answers the generic 500
/// (`utils/shared.ts:53`). The typed detail is for the log only, through
/// the injected logger (the headless backend drops `log` facade records).
fn settings_error_response(err: &SettingsError, logger: &SharedLogger) -> Response {
  logger.error(
    "settings request failed",
    &[
      ("event", json!("settings_request_failed")),
      ("detail", json!(err.to_string())),
    ],
  );
  internal_error_response()
}

/// `GET /api/settings/server` (`routes/settings.ts:59-78`).
#[utoipa::path(
  get,
  path = "/api/settings/server",
  operation_id = "getApiSettingsServer",
  tags = ["ai-safe"],
  summary = "Read server settings",
  responses(
    (status = 200, description = "Server settings"),
  )
)]
pub(crate) async fn get_server_settings(State(state): State<Arc<AppState>>) -> Response {
  match service::read_server_port(&state.db).await {
    Ok(configured_port) => Json(json!({
      "port": i64::from(state.current_port()),
      "configuredPort": configured_port,
      "defaultPort": i64::from(DEFAULT_PORT),
      "restartRequired": false,
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `GET /api/settings/desktop` (`routes/settings.ts:100-114`).
#[utoipa::path(
  get,
  path = "/api/settings/desktop",
  operation_id = "getApiSettingsDesktop",
  tags = ["ai-safe"],
  summary = "Read desktop settings",
  responses(
    (status = 200, description = "Desktop settings"),
  )
)]
pub(crate) async fn get_desktop_settings(State(state): State<Arc<AppState>>) -> Response {
  match service::read_desktop_settings(&state.db).await {
    Ok(settings) => Json(json!({
      "closeBehavior": settings.close_behavior,
      "rememberCloseChoice": settings.remember_close_choice,
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `GET /api/settings/appearance` (`routes/settings.ts:179-197`).
#[utoipa::path(
  get,
  path = "/api/settings/appearance",
  operation_id = "getApiSettingsAppearance",
  tags = ["ai-safe"],
  summary = "Read appearance settings and available themes",
  responses(
    (status = 200, description = "Appearance settings"),
  )
)]
pub(crate) async fn get_appearance_settings(State(state): State<Arc<AppState>>) -> Response {
  let themes = list_themes(&state, &state.themes_dir).await;
  let available: HashSet<String> = themes.iter().map(|(id, _)| id.clone()).collect();
  match service::read_appearance_settings_with_available(&state.db, available).await {
    Ok(settings) => Json(json!({
      "themeId": settings.theme_id,
      "colorScheme": settings.color_scheme,
      "themes": themes
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect::<Vec<_>>(),
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `GET /api/settings/ai-tools` (`routes/settings.ts:231-245`).
#[utoipa::path(
  get,
  path = "/api/settings/ai-tools",
  operation_id = "getApiSettingsAiTools",
  tags = ["ai-safe"],
  summary = "Read AI tool exposure settings",
  responses(
    (status = 200, description = "AI tool exposure settings"),
  )
)]
pub(crate) async fn get_ai_tools_settings(State(state): State<Arc<AppState>>) -> Response {
  match service::read_ai_tools_settings(&state.db).await {
    Ok(settings) => Json(json!({
      "enabled": settings.enabled,
      "groups": settings.groups_json(),
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

// ---------------------------------------------------------------------------
// Handlers — undocumented writes (mounted, never annotated)
// ---------------------------------------------------------------------------

/// `PUT /api/settings/server` (`routes/settings.ts:80-98`).
pub(crate) async fn put_server_settings(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_settings_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let obj = match body_object(&body) {
    Ok(obj) => obj,
    Err(response) => return response,
  };
  let port_value = obj.get("port").cloned().unwrap_or(Value::Null);
  if !is_valid_user_port(&port_value) {
    return validation_error("Port must be an integer between 1024 and 65535");
  }
  let port = json_integer(&port_value).expect("validated above");
  match service::write_server_port(&state.db, port).await {
    Ok(saved) => Json(json!({
      "port": saved,
      "restartRequired": saved != i64::from(state.current_port()),
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `PUT /api/settings/desktop` (`routes/settings.ts:116-145`): a
/// partial update merges with the stored values, so e.g. only the
/// remember checkbox cannot silently reset the close behavior.
pub(crate) async fn put_desktop_settings(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_settings_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let obj = match body_object(&body) {
    Ok(obj) => obj.clone(),
    Err(response) => return response,
  };
  let close_behavior = obj.get("closeBehavior");
  if let Some(value) = close_behavior {
    if !value.as_str().is_some_and(is_close_behavior) {
      return validation_error("closeBehavior must be one of: ask, minimize, quit");
    }
  }
  let remember = obj.get("rememberCloseChoice");
  if let Some(value) = remember {
    if value.as_bool().is_none() {
      return validation_error("rememberCloseChoice must be a boolean");
    }
  }
  // Read-current, merge, validate and write happen in one DB job, so a
  // concurrent partial PUT cannot be lost between the read and the write.
  match service::merge_desktop_settings(
    &state.db,
    close_behavior.and_then(Value::as_str).map(str::to_string),
    remember.and_then(Value::as_bool),
  )
  .await
  {
    Ok(written) => {
      // The shell's in-memory close-behaviour cache is updated only after
      // the write succeeded: a native close (Alt+F4, taskbar) then never
      // reads a stale startup value, even when `get_close_behavior` was
      // never invoked. A refused write changes nothing.
      state.notify_desktop_settings(&written);
      Json(json!({
        "closeBehavior": written.close_behavior,
        "rememberCloseChoice": written.remember_close_choice,
      }))
      .into_response()
    }
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `PUT /api/settings/appearance` (`routes/settings.ts:199-229`):
/// partial updates merge with the stored values.
pub(crate) async fn put_appearance_settings(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_settings_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let obj = match body_object(&body) {
    Ok(obj) => obj.clone(),
    Err(response) => return response,
  };
  let theme_id = obj.get("themeId");
  if let Some(value) = theme_id {
    if !value.as_str().is_some_and(is_valid_theme_id) {
      return validation_error("Invalid theme id");
    }
  }
  let color_scheme = obj.get("colorScheme");
  if let Some(value) = color_scheme {
    if !value.as_str().is_some_and(is_valid_color_scheme) {
      return validation_error("colorScheme must be one of: auto, light, dark");
    }
  }
  if let Some(value) = theme_id {
    let wanted = value.as_str().expect("validated above");
    if !list_themes(&state, &state.themes_dir)
      .await
      .iter()
      .any(|(id, _)| id == wanted)
    {
      return validation_error("Unknown theme");
    }
  }
  // The filesystem-backed theme check stays above, outside the DB job;
  // read-current, merge, validate and write run in one job so a
  // concurrent partial PUT cannot be lost between the read and the write.
  match service::merge_appearance_settings(
    &state.db,
    theme_id.and_then(Value::as_str).map(str::to_string),
    color_scheme.and_then(Value::as_str).map(str::to_string),
  )
  .await
  {
    Ok(written) => {
      // The pre-paint bootstrap is cached by theme id/scheme/mtimes;
      // an appearance change must not serve the previous one.
      state.theme_bootstrap_cache.invalidate();
      Json(json!({
        "themeId": written.theme_id,
        "colorScheme": written.color_scheme,
      }))
      .into_response()
    }
    Err(err) => settings_error_response(&err, &state.logger),
  }
}

/// `PUT /api/settings/ai-tools` (`routes/settings.ts:247-282`):
/// `enabled` coalesces (`??`) with the stored value — an explicit
/// `null` keeps it — while `groups` merges per known group.
pub(crate) async fn put_ai_tools_settings(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let body = match read_settings_body(req).await {
    Ok(body) => body,
    Err(response) => return response,
  };
  let obj = match body_object(&body) {
    Ok(obj) => obj.clone(),
    Err(response) => return response,
  };
  // `input.enabled ?? current.enabled`: an absent key or an explicit
  // JSON null keeps the stored flag, so `None` is passed to the merge.
  let enabled = match obj.get("enabled") {
    None | Some(Value::Null) => None,
    Some(value) => match value.as_bool() {
      Some(flag) => Some(flag),
      None => return validation_error("enabled must be a boolean"),
    },
  };
  let mut groups: Vec<(String, bool)> = Vec::new();
  if let Some(raw_groups) = obj.get("groups") {
    // Bun: `typeof rawGroups !== 'object' || rawGroups === null` is
    // refused; arrays pass that check and their index keys then fail
    // as unknown groups — mirrored here.
    let entries: Vec<(String, &Value)> = match raw_groups {
      Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
      Value::Array(items) => items
        .iter()
        .enumerate()
        .map(|(i, v)| (i.to_string(), v))
        .collect(),
      _ => return validation_error("groups must be an object"),
    };
    for (key, value) in entries {
      if !AI_TOOL_GROUPS.contains(&key.as_str()) {
        return validation_error(&format!("Unknown AI tool group: {key}"));
      }
      let Some(flag) = value.as_bool() else {
        return validation_error(&format!("AI tool group {key} must be a boolean"));
      };
      groups.push((key, flag));
    }
  }
  // Read-current, merge, validate and write happen in one DB job, so a
  // concurrent partial PUT cannot be lost between the read and the write.
  match service::merge_ai_tools_settings(&state.db, enabled, groups).await {
    Ok(written) => Json(json!({
      "enabled": written.enabled,
      "groups": written.groups_json(),
    }))
    .into_response(),
    Err(err) => settings_error_response(&err, &state.logger),
  }
}
