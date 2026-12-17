//! The settings router, mounted at `/api/settings`.

use super::body::method_not_found;
use super::handlers::{
  get_ai_tools_settings, get_appearance_settings, get_desktop_settings, get_server_settings,
  put_ai_tools_settings, put_appearance_settings, put_desktop_settings, put_server_settings,
};
use crate::core::state::AppState;
use axum::{routing::get, Router};
use std::sync::Arc;

/// The settings router (`app.route('/api/settings', …)`, `app.ts:313-322`).
pub fn settings_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/server",
      get(get_server_settings)
        .put(put_server_settings)
        .fallback(method_not_found),
    )
    .route(
      "/desktop",
      get(get_desktop_settings)
        .put(put_desktop_settings)
        .fallback(method_not_found),
    )
    .route(
      "/appearance",
      get(get_appearance_settings)
        .put(put_appearance_settings)
        .fallback(method_not_found),
    )
    .route(
      "/ai-tools",
      get(get_ai_tools_settings)
        .put(put_ai_tools_settings)
        .fallback(method_not_found),
    )
}
