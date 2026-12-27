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
  internal_error_response, json_error, json_error_with_code, ApiErrorCode,
  PAGE_VERSION_CONFLICT_MESSAGE,
};
use crate::core::logging::SharedLogger;
use crate::features::pages::models::PageError;
use axum::{
  http::StatusCode,
  response::{IntoResponse, Response},
};
use serde_json::json;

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
///
/// State-less fallback: call sites that hold the shared
/// [`AppState`](crate::core::state::AppState) should prefer
/// [`page_error_response_with_logger`], which reports a database failure
/// through the injected logger instead of the `log` facade (whose records
/// the headless backend drops). This function stays for the
/// [`IntoResponse`] impl and for call sites without state; its database
/// branch keeps the `log::error!` line.
pub fn page_error_response(err: &PageError) -> Response {
  match err {
    PageError::Validation(message) | PageError::PageValidation(message) => {
      json_error(StatusCode::BAD_REQUEST, ApiErrorCode::InvalidRequest, message)
    }
    PageError::NotFound(_) => {
      json_error(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, "Page not found")
    }
    PageError::VersionConflict { .. } => json_error(
      StatusCode::CONFLICT,
      ApiErrorCode::VersionConflict,
      PAGE_VERSION_CONFLICT_MESSAGE,
    ),
    PageError::Hierarchy { message, status } => {
      let code = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
      let api_code = match code {
        StatusCode::NOT_FOUND => ApiErrorCode::NotFound,
        StatusCode::CONFLICT => ApiErrorCode::VersionConflict,
        StatusCode::FORBIDDEN => ApiErrorCode::Forbidden,
        StatusCode::INTERNAL_SERVER_ERROR => ApiErrorCode::InternalError,
        _ => ApiErrorCode::InvalidRequest,
      };
      json_error(code, api_code, message)
    }
    PageError::RecoveryDataExpired => json_error_with_code(
      StatusCode::GONE,
      &err.to_string(),
      ApiErrorCode::RecoveryDataExpired,
    ),
    PageError::DiagramNotFound => json_error(
      StatusCode::NOT_FOUND,
      ApiErrorCode::NotFound,
      "Diagram not found",
    ),
    PageError::DiagramMalformed(message) => json_error(
      StatusCode::UNPROCESSABLE_ENTITY,
      ApiErrorCode::InvalidRequest,
      message,
    ),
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

/// State-aware variant of [`page_error_response`] for handlers holding the
/// shared [`AppState`](crate::core::state::AppState). A
/// `PageError::Database` failure emits one structured error event through
/// the injected logger (the one the app writes to `logs/rtwiki.log`), with
/// the detail kept for the log only, and still answers Bun's generic 500
/// body. Every other variant builds exactly the response
/// [`page_error_response`] does, without logging.
pub fn page_error_response_with_logger(err: &PageError, logger: &SharedLogger) -> Response {
  match err {
    PageError::Database(core) => {
      logger.error(
        "pages request failed",
        &[
          ("event", json!("pages_request_failed")),
          ("detail", json!(core.to_string())),
        ],
      );
      internal_error_response()
    }
    other => page_error_response(other),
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
    let (status, body) = body_json(page_error_response(&PageError::PageValidation("bad content".into()))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, serde_json::json!({"error": "bad content", "code": "invalid_request"}));

    let (status, body) = body_json(page_error_response(&PageError::NotFound("abc".into()))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, serde_json::json!({"error": "Page not found", "code": "not_found"}));

    let (status, body) = body_json(page_error_response(&PageError::VersionConflict { expected: 1, actual: 2 })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body, serde_json::json!({"error": PAGE_VERSION_CONFLICT_MESSAGE, "code": "version_conflict"}));

    let (status, body) = body_json(page_error_response(&PageError::Hierarchy { message: "Cannot move a page into itself".into(), status: 400 })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, serde_json::json!({"error": "Cannot move a page into itself", "code": "invalid_request"}));

    let (status, body) = body_json(page_error_response(&PageError::RecoveryDataExpired)).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(body, serde_json::json!({"error": "This change is too old to undo.", "code": "recovery_data_expired"}));

    let (status, body) = body_json(page_error_response(&PageError::DiagramMalformed("broken".into()))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, serde_json::json!({"error": "broken", "code": "invalid_request"}));

    // Database internals never leak.
    let (status, body) = body_json(page_error_response(&PageError::Database(crate::core::error::CoreError::WorkerShutdown))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, serde_json::json!({"error": "Internal server error", "code": "internal_error"}));

    // The service-visible Display is stable and the raw error stays
    // reachable only as the `source` (for logs/diagnostics).
    let db_error = PageError::Database(crate::core::error::CoreError::Database(
      rusqlite::Error::InvalidQuery,
    ));
    assert_eq!(db_error.to_string(), "Internal server error");
    assert!(std::error::Error::source(&db_error).is_some());
  }

  /// Captures structured logger events as `level|message|key=value …`.
  #[derive(Clone, Default)]
  struct CapturingLogger {
    events: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
  }

  impl CapturingLogger {
    fn events(&self) -> Vec<String> {
      self.events.lock().expect("log lock").clone()
    }
  }

  impl crate::core::logging::Logger for CapturingLogger {
    fn info(&self, _message: &str, _context: crate::core::logging::LogContext<'_>) {}
    fn warn(&self, _message: &str, _context: crate::core::logging::LogContext<'_>) {}
    fn error(&self, message: &str, context: crate::core::logging::LogContext<'_>) {
      let fields = context
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
      self
        .events
        .lock()
        .expect("log lock")
        .push(format!("error|{message}|{fields}"));
    }
  }

  #[tokio::test]
  async fn database_errors_log_through_the_injected_logger() {
    let logger = CapturingLogger::default();
    let shared: SharedLogger = std::sync::Arc::new(logger.clone());

    let (status, body) = body_json(page_error_response_with_logger(
      &PageError::Database(crate::core::error::CoreError::WorkerShutdown),
      &shared,
    ))
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
      body,
      serde_json::json!({"error": "Internal server error", "code": "internal_error"})
    );
    let events = logger.events();
    assert_eq!(events.len(), 1, "one structured event: {events:?}");
    assert!(
      events[0].starts_with("error|pages request failed|"),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("event=\"pages_request_failed\""),
      "{}",
      events[0]
    );
    assert!(
      events[0].contains("detail=\"database worker is shut down\""),
      "the detail is the CoreError Display: {}",
      events[0]
    );

    // Every other variant maps its response without logging.
    for err in [
      PageError::PageValidation("bad content".into()),
      PageError::NotFound("abc".into()),
      PageError::VersionConflict {
        expected: 1,
        actual: 2,
      },
      PageError::Hierarchy {
        message: "Cannot move a page into itself".into(),
        status: 400,
      },
      PageError::RecoveryDataExpired,
      PageError::DiagramNotFound,
      PageError::DiagramMalformed("broken".into()),
    ] {
      let _ = page_error_response_with_logger(&err, &shared).into_body();
    }
    assert_eq!(
      logger.events().len(),
      1,
      "only the Database variant logs: {:?}",
      logger.events()
    );
  }
}
