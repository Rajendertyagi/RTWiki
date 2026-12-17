//! HTTP layer (plan §2.2 `http/`): router composition, middleware,
//! static serving and the OpenAPI/AI-manifest plumbing. Phase 4
//! Round A mounts only `/health`, `/openapi.json`, `/api/ai/tools`
//! and the static fallback; feature routes arrive in Rounds B/C.
//! No listener is bound in this module (Phase 9 owns serving).

pub mod middleware;
pub mod openapi;
pub mod query;
pub mod router;
pub mod static_assets;

pub use middleware::{
  api_cache_middleware, document_csp_middleware, host_guard, nonce_middleware, origin_guard,
  read_json, read_json_with_limit, security_headers_middleware, with_document_csp, DocumentCsp,
  PreviewNonce, RENDER_COMPILER_WORKER_CSP,
};
pub use openapi::{
  ai_tools, derive_ai_tools, generate_spec, health, openapi_json, tool_group_for_path,
};
pub use router::build_router;

use crate::core::error::{
  internal_error_response, json_error, json_error_with_code, PAGE_VERSION_CONFLICT_MESSAGE,
};
use crate::features::pages::models::PageError;
use axum::{
  http::StatusCode,
  response::{IntoResponse, Response},
};

/// Maps a pages-slice error to its Bun HTTP shape — the single place
/// (`src/server/routes/pages.ts`):
///
/// - `Validation` / `PageValidation` → `400 {"error": <message>}`
///   (Zod first issue / `PageValidationError`, `pages.ts:175,182`);
/// - `NotFound` → `404 {"error":"Page not found"}` (the route's
///   null-page body, `pages.ts:370`);
/// - `VersionConflict` → `409` with
///   [`PAGE_VERSION_CONFLICT_MESSAGE`] (`pages.ts:557,682,731`);
/// - `Hierarchy` → `{"error": <message>}` at its own status
///   (`pages.ts:185,224,299,768,874`);
/// - `RecoveryDataExpired` → `410 {"error": <message>,
///   "code":"recovery_data_expired"}` (`pages.ts:340,622`);
/// - `DiagramNotFound` → `404 {"error":"Diagram not found"}`;
///   `DiagramMalformed` → `422 {"error": <message>}`;
/// - `UnknownPageType` / `UnknownNoteIdentity` / prune / database
///   failures → the generic 500. Bun's routes catch only the typed
///   cases above and answer everything else with
///   `internalErrorResponse`, so SQLite/parser internals never leak.
pub fn page_error_response(err: &PageError) -> Response {
  match err {
    PageError::Validation(message) | PageError::PageValidation(message) => {
      json_error(StatusCode::BAD_REQUEST, message)
    }
    PageError::NotFound(_) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    PageError::VersionConflict { .. } => {
      json_error(StatusCode::CONFLICT, PAGE_VERSION_CONFLICT_MESSAGE)
    }
    PageError::Hierarchy { message, status } => {
      let code = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
      json_error(code, message)
    }
    PageError::RecoveryDataExpired => {
      json_error_with_code(StatusCode::GONE, &err.to_string(), "recovery_data_expired")
    }
    PageError::DiagramNotFound => json_error(StatusCode::NOT_FOUND, "Diagram not found"),
    PageError::DiagramMalformed(message) => json_error(StatusCode::UNPROCESSABLE_ENTITY, message),
    PageError::UnknownPageType(_)
    | PageError::UnknownNoteIdentity(_)
    | PageError::PruneDanglingReferences => internal_error_response(),
    PageError::Database(core) => {
      // The detail (SQLite text, worker state) is for the log only; the
      // response is Bun's generic 500 body.
      log::error!("pages request failed: {core}");
      internal_error_response()
    }
  }
}

impl IntoResponse for PageError {
  fn into_response(self) -> Response {
    page_error_response(&self)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::Value;

  async fn body_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
      .await
      .expect("collect");
    (status, serde_json::from_slice(&bytes).expect("json body"))
  }

  #[tokio::test]
  async fn page_error_shapes_match_bun_routes() {
    let (status, body) = body_json(page_error_response(&PageError::PageValidation(
      "bad content".into(),
    )))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, serde_json::json!({"error": "bad content"}));

    let (status, body) = body_json(page_error_response(&PageError::NotFound("abc".into()))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, serde_json::json!({"error": "Page not found"}));

    let (status, body) = body_json(page_error_response(&PageError::VersionConflict {
      expected: 1,
      actual: 2,
    }))
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
      body,
      serde_json::json!({"error": PAGE_VERSION_CONFLICT_MESSAGE})
    );

    let (status, body) = body_json(page_error_response(&PageError::Hierarchy {
      message: "Cannot move a page into itself".into(),
      status: 400,
    }))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
      body,
      serde_json::json!({"error": "Cannot move a page into itself"})
    );

    let (status, body) = body_json(page_error_response(&PageError::RecoveryDataExpired)).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(
      body,
      serde_json::json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"})
    );

    let (status, body) = body_json(page_error_response(&PageError::DiagramMalformed(
      "broken".into(),
    )))
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, serde_json::json!({"error": "broken"}));

    // Database internals never leak.
    let (status, body) = body_json(page_error_response(&PageError::Database(
      crate::core::error::CoreError::WorkerShutdown,
    )))
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, serde_json::json!({"error": "Internal server error"}));

    // The service-visible Display is stable and the raw error stays
    // reachable only as the `source` (for logs/diagnostics).
    let db_error = PageError::Database(crate::core::error::CoreError::Database(
      rusqlite::Error::InvalidQuery,
    ));
    assert_eq!(db_error.to_string(), "Internal server error");
    assert!(std::error::Error::source(&db_error).is_some());
  }
}
