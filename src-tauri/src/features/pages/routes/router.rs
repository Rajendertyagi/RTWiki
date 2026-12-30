use super::*;

/// Wrong-method fallback for every pages MethodRouter: Bun has no
/// 405 — an unmatched method+path falls through to `app.notFound`
/// (`app.ts:402`), the JSON `{"error":"Not found","code":"not_found"}` body.
async fn method_not_found() -> Response {
  not_found_response()
}

/// The pages router (`app.route('/api/pages', …)`, `app.ts:274`).
/// Static segments (`batch`, `trash`) win over `{id}` in Axum's
/// matchit tree, as Hono's radix tree resolves them.
pub fn pages_router() -> Router<Arc<AppState>> {
  Router::new()
    .route(
      "/",
      get(list_pages).post(create_page).fallback(method_not_found),
    )
    .route(
      "/batch",
      post(create_pages_batch).fallback(method_not_found),
    )
    .route(
      "/batch-delete",
      post(batch_delete).fallback(method_not_found),
    )
    .route("/batch-move", post(batch_move).fallback(method_not_found))
    .route(
      "/batch-restore",
      post(batch_restore).fallback(method_not_found),
    )
    .route("/tree", get(list_tree).fallback(method_not_found))
    .route("/trash", get(list_trash).fallback(method_not_found))
    .route(
      "/{id}",
      get(get_page)
        .patch(update_page)
        .delete(delete_page)
        .fallback(method_not_found),
    )
    .route(
      "/{id}/attachments",
      get(crate::features::attachments::routes::list_page_attachments).fallback(method_not_found),
    )
    .route(
      "/{id}/diagrams",
      get(list_diagrams).fallback(method_not_found),
    )
    .route(
      "/{id}/diagrams/{index}",
      get(get_diagram)
        .patch(update_diagram)
        .fallback(method_not_found),
    )
    .route(
      "/{id}/backlinks",
      get(list_backlinks).fallback(method_not_found),
    )
    .route("/{id}/links", get(list_links).fallback(method_not_found))
    .route(
      "/{id}/revisions",
      get(list_revisions).fallback(method_not_found),
    )
    .route(
      "/{id}/revisions/{revId}/restore",
      post(restore_revision).fallback(method_not_found),
    )
    .route(
      "/{id}/convert",
      post(convert_page).fallback(method_not_found),
    )
    .route("/{id}/move", post(move_page).fallback(method_not_found))
    .route(
      "/{id}/duplicate",
      post(duplicate_page).fallback(method_not_found),
    )
    .route(
      "/{id}/restore",
      post(restore_page).fallback(method_not_found),
    )
    .route(
      "/{id}/permanent",
      delete(permanent_delete).fallback(method_not_found),
    )
}

/// The recovery router (`app.route('/api/recovery', …)`, `app.ts:275`).
pub fn recovery_router() -> Router<Arc<AppState>> {
  Router::new().route(
    "/operations",
    get(list_operations).fallback(method_not_found),
  )
}
