//! The schedule and preset routers, mounted by `http/router.rs` under
//! Bun's prefixes.

use super::handlers_entries::{
  create_entry, create_reminder, delete_entry, delete_reminder, get_entry, get_reminder,
  list_entries, list_reminders, update_entry, update_reminder,
};
use super::handlers_presets::{
  apply_preset, create_preset, delete_preset, list_presets, update_preset,
};
use super::validation::method_not_found;
use crate::core::state::AppState;
use axum::{
  routing::{get, patch, post},
  Router,
};
use std::sync::Arc;

/// The presets router (`app.route('/api/schedule/presets', …)`,
/// `app.ts:280`), nested under the schedule router.
pub fn presets_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/",
      get(list_presets)
        .post(create_preset)
        .fallback(method_not_found),
    )
    .route("/apply", post(apply_preset).fallback(method_not_found))
    .route(
      "/{id}",
      patch(update_preset)
        .delete(delete_preset)
        .fallback(method_not_found),
    )
}

/// The schedule router (`app.route('/api/schedule', …)`, `app.ts:279`).
pub fn schedule_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/entries",
      get(list_entries)
        .post(create_entry)
        .fallback(method_not_found),
    )
    .route(
      "/entries/{id}",
      get(get_entry)
        .patch(update_entry)
        .delete(delete_entry)
        .fallback(method_not_found),
    )
    .route(
      "/reminders",
      get(list_reminders)
        .post(create_reminder)
        .fallback(method_not_found),
    )
    .route(
      "/reminders/{id}",
      get(get_reminder)
        .patch(update_reminder)
        .delete(delete_reminder)
        .fallback(method_not_found),
    )
    .nest("/presets", presets_router())
}
