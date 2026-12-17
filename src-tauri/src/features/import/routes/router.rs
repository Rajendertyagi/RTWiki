//! Router (registered by `http/router.rs` under `/api/import`).

use super::handlers_import::{confirm_import, discard_preview, import_file, preview_import};
use super::handlers_revision::file_note_revision;
use crate::core::error::not_found_response;
use crate::core::state::AppState;
use axum::{
    response::Response,
    routing::{delete, post},
    Router,
};
use std::sync::Arc;

/// Wrong-method fallback: Bun has no 405, an unmatched method+path falls
/// through to `app.notFound`.
async fn method_not_found() -> Response {
    not_found_response()
}

/// The import router (`app.route('/api/import', …)`). Registered by
/// `http/router.rs`.
pub fn import_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", post(import_file).fallback(method_not_found))
        .route("/preview", post(preview_import).fallback(method_not_found))
        .route(
            "/preview/{id}",
            delete(discard_preview).fallback(method_not_found),
        )
        .route("/confirm", post(confirm_import).fallback(method_not_found))
        .route(
            "/file-note-revision",
            post(file_note_revision).fallback(method_not_found),
        )
}
