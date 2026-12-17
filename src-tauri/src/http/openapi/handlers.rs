//! HTTP handlers for `/health`, `/openapi.json` and `/api/ai/tools`
//! (ported from `src/server/app.ts`).

use crate::core::config::{APP_NAME, APP_VERSION, HEALTH_PATH};
use crate::core::error::not_found_response;
use crate::core::state::AppState;
use crate::features::settings::repo::AiToolsSettings;
use axum::{
  body::{Body, Bytes},
  extract::{Request, State},
  http::{header, HeaderValue, Method, StatusCode},
  response::{IntoResponse, Response},
  Json,
};
use serde_json::{json, Value};
use std::sync::Arc;

use super::tools::tool_group_for_path;

/// `GET /health` (`app.ts:248-272`): cheap liveness only —
/// a `SELECT 1` round-trip, never the startup integrity check. The
/// timestamp is taken before the probe, as Bun does. Deliberately
/// unannotated: Bun's route carries no `describeRoute` metadata, so
/// `generateSpecs` skips it and `/openapi.json` has no `/health`
/// path — the Rust document matches by leaving this handler out of
/// `ApiDoc` entirely (Round C correction; the handler's behaviour
/// is unchanged). Non-GET methods answer the router `notFound`
/// body, matching Bun (the route is GET-only and every other
/// method falls through to `notFound`).
pub async fn health(State(state): State<Arc<AppState>>, req: Request<Body>) -> Response {
  // Hono GET routes also answer HEAD; every other method falls
  // through to notFound, as Bun's does.
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let timestamp = chrono::Utc::now()
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  let ready = state
    .db
    .submit(|conn| {
      conn.query_row("SELECT 1", [], |_| Ok(()))?;
      Ok(())
    })
    .await
    .is_ok();
  let (status, ready_flag) = if ready {
    (StatusCode::OK, true)
  } else {
    (StatusCode::SERVICE_UNAVAILABLE, false)
  };
  (
    status,
    Json(json!({
      "status": if ready_flag { "ok" } else { "error" },
      "app": APP_NAME,
      "version": APP_VERSION,
      "db": { "ready": ready_flag },
      "time": timestamp,
    })),
  )
    .into_response()
}

/// `GET /openapi.json` (`app.ts:352-355`): the cached spec with
/// `content-type: application/json`. Non-GET answers `notFound`, as
/// Bun's fall-through does. The spec is carried as `Bytes`, so cloning
/// it per request is O(1) instead of copying the whole document.
pub async fn openapi_json(spec_json: Bytes, req: Request<Body>) -> Response {
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let mut response = Response::new(Body::from(spec_json));
  response.headers_mut().insert(
    header::CONTENT_TYPE,
    HeaderValue::from_static("application/json"),
  );
  response
}

/// `GET /api/ai/tools` (`app.ts:357-375`): applies the DB `ai.tools`
/// settings to the tool list derived once at router construction. A
/// settings read failure answers the catch-all `{enabled:false,
/// groups:{}}` (empty groups, not defaults). Disabled → empty tools,
/// answered before any tool is touched. Enabled → only tools whose
/// group is enabled. No query parameters are read: group/enabled come
/// from the DB only. Non-GET answers `notFound`.
pub async fn ai_tools(
  all_tools: Arc<Vec<Value>>,
  state: Arc<AppState>,
  req: Request<Body>,
) -> Response {
  if req.method() != Method::GET && req.method() != Method::HEAD {
    return not_found_response();
  }
  let settings: AiToolsSettings = match state.read_ai_tools_settings().await {
    Ok(settings) => settings,
    Err(_) => AiToolsSettings {
      enabled: false,
      groups: Vec::new(),
    },
  };
  if !settings.enabled {
    return Json(json!({
      "tools": [],
      "enabled": false,
      "groups": settings.groups_json(),
    }))
    .into_response();
  }
  let tools: Vec<Value> = all_tools
    .iter()
    .filter(|tool| {
      let path = tool.get("path").and_then(Value::as_str).unwrap_or("");
      settings.group_enabled(tool_group_for_path(path))
    })
    .cloned()
    .collect();
  Json(json!({
    "tools": tools,
    "enabled": true,
    "groups": settings.groups_json(),
  }))
  .into_response()
}

/// The health path constant, re-exported so the router mounts the
/// handler at the one defined path.
pub const HEALTH_ROUTE: &str = HEALTH_PATH;
