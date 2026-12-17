//! Router (mounted by `http/router.rs` under `/api/attachments`).

use super::helpers::method_not_found;
use super::markdown::get_attachment_markdown;
use super::read::{download_attachment, get_attachment_text, list_attachments};
use super::trash::{
  list_trash, permanent_delete_attachment, restore_attachment, soft_delete_attachment,
  view_attachment,
};
use super::upload::upload_attachment;
use crate::core::state::AppState;
use axum::{
  routing::{delete, get, post},
  Router,
};
use std::sync::Arc;

/// The attachments router (`app.route('/api/attachments', …)`,
/// `app.ts:286`).
pub fn attachments_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/",
      get(list_attachments)
        .post(upload_attachment)
        .fallback(method_not_found),
    )
    .route("/trash", get(list_trash).fallback(method_not_found))
    .route(
      "/{id}",
      get(download_attachment)
        .delete(soft_delete_attachment)
        .fallback(method_not_found),
    )
    .route(
      "/{id}/view",
      get(view_attachment).fallback(method_not_found),
    )
    .route(
      "/{id}/text",
      get(get_attachment_text).fallback(method_not_found),
    )
    .route(
      "/{id}/markdown",
      get(get_attachment_markdown).fallback(method_not_found),
    )
    .route(
      "/{id}/restore",
      post(restore_attachment).fallback(method_not_found),
    )
    .route(
      "/{id}/permanent",
      delete(permanent_delete_attachment).fallback(method_not_found),
    )
}
