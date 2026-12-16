//! Attachment HTTP routes (Phase 5 Round B) — port of
//! `src/server/attachments/attachment-routes.ts` (read/operation half)
//! plus `GET /api/pages/{id}/attachments` from
//! `src/server/routes/pages.ts:384-412` (deferred from Phase 4, now in
//! scope), mounted at `/api/attachments`.
//!
//! Bun route inventory and disposition:
//!
//! | Bun route | Rust |
//! |---|---|
//! | `POST /api/attachments` (ai-safe upload) | **Deferred — Phase 7** (ingest pipeline); falls through to the router `notFound` body |
//! | `GET /api/attachments` (ai-safe list) | `list_attachments` |
//! | `GET /api/attachments/trash` | `list_trash` (undocumented, unannotated) |
//! | `GET /api/attachments/{id}` (ai-safe download) | `download_attachment` |
//! | `GET /api/attachments/{id}/view` | `view_attachment` (undocumented, unannotated) |
//! | `GET /api/attachments/{id}/text` (ai-safe) | `get_attachment_text` |
//! | `GET /api/attachments/{id}/markdown` (ai-safe) | **Deferred — Phase 7** (parser-dependent); unmounted |
//! | `DELETE /api/attachments/{id}` | `soft_delete_attachment` (undocumented) |
//! | `POST /api/attachments/{id}/restore` | `restore_attachment` (undocumented) |
//! | `DELETE /api/attachments/{id}/permanent` | `permanent_delete_attachment` (undocumented) |
//! | `GET /api/pages/{id}/attachments` (ai-safe) | `list_page_attachments` (registered in the pages router) |
//!
//! The same-origin refusal Bun repeats per-route on the mutating
//! handlers is already applied app-wide by the origin guard in
//! `http/router.rs`, exactly as Bun's app-level guard (`app.ts:238-240`)
//! fires before these handlers in production — so it is not duplicated
//! here. Bun's `available` flag (`Boolean(deps.dataDir)`, `app.ts:289`)
//! has no Rust counterpart: the embedded backend always has its data
//! directory, so the 503 branch is unreachable and unported.
//!
//! OpenAPI: the four ported `ai-safe` operations are annotated with the
//! exact capture `operationId`s, summaries, descriptions and
//! parameters (Phase 0 capture). The deferred ai-safe operations
//! (`postApiAttachments`, `getApiAttachmentsByIdMarkdown`,
//! `postApiImport`) stay absent from the spec and the manifest until
//! Phase 7, and the undocumented operations stay unannotated, exactly
//! as Bun's `generateSpecs` skip leaves them out.

use super::models::{
  accepted_document_format_for, content_disposition, has_extracted_text, is_servable_document,
  AttachmentKind, DOCUMENT_CONTENT_SECURITY_POLICY, DOCUMENT_VIEW_CONTENT_SECURITY_POLICY,
};
use super::service::{self, AttachmentDownload};
use crate::core::error::{internal_error_response, json_error, json_error_with_code, not_found_response};
use crate::core::state::AppState;
use crate::features::pages::models::is_js_whitespace;
use crate::http::with_document_csp;
use axum::{
  body::Body,
  extract::{Path, Request, State},
  http::{header, HeaderValue, StatusCode},
  response::{IntoResponse, Response},
  routing::{delete, get, post},
  Json, Router,
};
use serde_json::json;
use std::sync::Arc;

/// Pagination window (`attachment-routes.ts:326-327`).
const DEFAULT_ATTACHMENT_LIMIT: f64 = 50.0;
const MIN_ATTACHMENT_LIMIT: f64 = 1.0;
const MAX_ATTACHMENT_LIMIT: f64 = 100.0;
const MIN_ATTACHMENT_OFFSET: f64 = 0.0;

/// Wrong-method fallback: Bun has no 405 — an unmatched method+path
/// falls through to `app.notFound` (`app.ts:402`).
async fn method_not_found() -> Response {
  not_found_response()
}

fn not_found() -> Response {
  json_error(StatusCode::NOT_FOUND, "Not found")
}

// ---------------------------------------------------------------------------
// Query parsing (Hono `c.req.query` semantics, as in the pages routes:
// first value wins, `+` decodes to space, malformed escapes stay literal)
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      }
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| -> Option<u8> {
          match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
          }
        };
        match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
          (Some(hi), Some(lo)) => {
            out.push(hi * 16 + lo);
            i += 3;
          }
          _ => {
            out.push(bytes[i]);
            i += 1;
          }
        }
      }
      b => {
        out.push(b);
        i += 1;
      }
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

fn query_first<'a>(query: Option<&'a str>, name: &str) -> Option<String> {
  let query = query?;
  for pair in query.split('&') {
    if pair.is_empty() {
      continue;
    }
    let (key, value) = match pair.split_once('=') {
      Some((k, v)) => (k, v),
      None => (pair, ""),
    };
    if percent_decode(key) == name {
      return Some(percent_decode(value));
    }
  }
  None
}

/// JS `Number(raw)` for the pagination parameters
/// (`attachment-routes.ts:326-327`): whitespace-trimmed, empty is 0,
/// `0x`/`0b`/`0o` literals accepted, anything unparseable is NaN.
fn js_number(raw: &str) -> f64 {
  let trimmed = raw.trim_matches(is_js_whitespace);
  if trimmed.is_empty() {
    return 0.0;
  }
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
  }
  trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn is_integer(value: f64) -> bool {
  value.is_finite() && value.fract() == 0.0
}

// ---------------------------------------------------------------------------
// Handlers — ai-safe operations (annotated; see module docs)
// ---------------------------------------------------------------------------

/// `GET /api/attachments` (`attachment-routes.ts:309-347`): the living
/// list, metadata only, invalid windows refused rather than clamped.
#[utoipa::path(
  get,
  path = "/api/attachments",
  operation_id = "getApiAttachments",
  tags = ["ai-safe"],
  summary = "List living attachments",
  description = "Returns a bounded attachment list with metadata only. limit and offset control the window.",
  params(
    ("limit" = Option<i64>, Query),
    ("offset" = Option<i64>, Query),
  ),
  responses(
    (status = 200, description = "Attachment list"),
    (status = 400, description = "Invalid query"),
  )
)]
pub(crate) async fn list_attachments(
  State(state): State<Arc<AppState>>,
  req: Request<Body>,
) -> Response {
  let query = req.uri().query().map(str::to_string);
  let limit = match query_first(query.as_deref(), "limit") {
    None => DEFAULT_ATTACHMENT_LIMIT,
    Some(raw) => js_number(&raw),
  };
  let offset = match query_first(query.as_deref(), "offset") {
    None => MIN_ATTACHMENT_OFFSET,
    Some(raw) => js_number(&raw),
  };
  if !is_integer(limit)
    || limit < MIN_ATTACHMENT_LIMIT
    || limit > MAX_ATTACHMENT_LIMIT
    || !is_integer(offset)
    || offset < MIN_ATTACHMENT_OFFSET
  {
    return json_error(
      StatusCode::BAD_REQUEST,
      "Invalid pagination: limit must be an integer from 1 to 100 and offset a non-negative integer",
    );
  }
  match service::list_living_page(&state.db, limit as i64, offset as i64).await {
    Ok((attachments, total)) => {
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Err(_) => internal_error_response(),
  }
}

/// Builds the byte-serving response shared by download and view
/// (`attachment-routes.ts:384-414,460-481`): stored mime, nosniff,
/// `private, no-cache`, quoted-id ETag, and a content length declared
/// from the blob's actual length. Documents additionally carry the
/// disposition and the per-response document CSP (promoted by the
/// outermost middleware, as Bun's `DOCUMENT_CSP_KEY` override is).
fn serve_bytes(download: AttachmentDownload, disposition_kind: &str, csp: &str) -> Response {
  let record = &download.record;
  let blob_len = download.bytes.blob_len.expect("checked by caller");
  let mut response = Response::new(Body::from(download.bytes.bytes));
  let headers = response.headers_mut();
  let mime = HeaderValue::from_str(&record.mime_type)
    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
  headers.insert(header::CONTENT_TYPE, mime);
  headers.insert(
    header::X_CONTENT_TYPE_OPTIONS,
    HeaderValue::from_static("nosniff"),
  );
  headers.insert(
    header::CACHE_CONTROL,
    HeaderValue::from_static("private, no-cache"),
  );
  if let Ok(etag) = HeaderValue::from_str(&format!("\"{}\"", record.id)) {
    headers.insert(header::ETAG, etag);
  }
  headers.insert(
    header::CONTENT_LENGTH,
    HeaderValue::from_str(&blob_len.max(0).to_string()).expect("digits are a valid header value"),
  );
  if record.kind == AttachmentKind::Document {
    let fallback_ext = accepted_document_format_for(Some(&record.mime_type))
      .map(|format| format.ext)
      .unwrap_or("bin");
    let disposition =
      content_disposition(disposition_kind, record.original_name.as_deref(), fallback_ext);
    if let Ok(value) = HeaderValue::from_str(&disposition) {
      headers.insert(header::CONTENT_DISPOSITION, value);
    }
    return with_document_csp(response, csp);
  }
  response
}

/// `GET /api/attachments/{id}` (`attachment-routes.ts:362-416`): forced
/// download for documents; images serve inline with no disposition.
/// A legacy NULL-data row (or a never-migrated `bytes_stored = 1` row
/// with NULL data) has no stream and answers 404, as Bun does.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}",
  operation_id = "getApiAttachmentsById",
  tags = ["ai-safe"],
  summary = "Download an attachment by id",
  description = "Returns the stored bytes. Documents are forced downloads with a blocking CSP.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Attachment bytes"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn download_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => {
      if download.bytes.blob_len.is_none() {
        return not_found();
      }
      serve_bytes(download, "attachment", DOCUMENT_CONTENT_SECURITY_POLICY)
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `GET /api/attachments/{id}/text` (`attachment-routes.ts:484-505`):
/// extracted text as JSON, never markup. The bytes are not consulted,
/// so a legacy NULL-data row still answers its extracted text.
#[utoipa::path(
  get,
  path = "/api/attachments/{id}/text",
  operation_id = "getApiAttachmentsByIdText",
  tags = ["ai-safe"],
  summary = "Read an attachment’s extracted text",
  description = "Returns extracted text as JSON, never as markup.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Extracted text"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn get_attachment_text(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_living(&state.db, &id).await {
    Ok(Some(record)) => {
      let format = accepted_document_format_for(Some(&record.mime_type))
        .map(|format| serde_json::Value::String(format.ext.to_string()))
        .unwrap_or(serde_json::Value::Null);
      Json(json!({
        "text": record.extracted_text.clone().unwrap_or_default(),
        "kind": record.kind.as_str(),
        "format": format,
        "extracted": has_extracted_text(record.extracted_text.as_deref()),
      }))
      .into_response()
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `GET /api/pages/{id}/attachments` (`pages.ts:384-412`): the living
/// attachments a page references, in reference order. Registered in
/// the pages router; the handler lives here with the slice that owns
/// the read.
#[utoipa::path(
  get,
  path = "/api/pages/{id}/attachments",
  operation_id = "getApiPagesByIdAttachments",
  tags = ["ai-safe"],
  summary = "List the attachments a page references",
  description = "Returns metadata for living attachments referenced by the page content.",
  params(("id" = String, Path)),
  responses(
    (status = 200, description = "Attachment list"),
    (status = 404, description = "Not found"),
  )
)]
pub(crate) async fn list_page_attachments(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::list_page_attachments(&state.db, &id).await {
    Ok(Some(attachments)) => {
      let total = attachments.len();
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Ok(None) => json_error(StatusCode::NOT_FOUND, "Page not found"),
    Err(_) => internal_error_response(),
  }
}

// ---------------------------------------------------------------------------
// Handlers — undocumented operations (mounted, never annotated)
// ---------------------------------------------------------------------------

/// `GET /api/attachments/trash` (`attachment-routes.ts:353-360`): the
/// trash contains ONLY soft-deleted rows. Registered before `/{id}` so
/// the literal `trash` cannot be swallowed as an attachment id.
pub(crate) async fn list_trash(State(state): State<Arc<AppState>>) -> Response {
  match service::list_trashed(&state.db).await {
    Ok(records) => {
      let total = records.len();
      let attachments: Vec<serde_json::Value> =
        records.iter().map(service::to_response_value).collect();
      Json(json!({"attachments": attachments, "total": total})).into_response()
    }
    Err(_) => internal_error_response(),
  }
}

/// `GET /api/attachments/{id}/view` (`attachment-routes.ts:434-482`):
/// serve a document inline. Only a document may be rendered (400
/// otherwise); signature-less and legacy-Office documents are refused
/// with 404 even though their bytes download.
pub(crate) async fn view_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::get_download(&state.db, &id).await {
    Ok(Some(download)) => {
      if download.record.kind != AttachmentKind::Document {
        return json_error(StatusCode::BAD_REQUEST, "Not a document");
      }
      if !is_servable_document(&download.record.mime_type) {
        return not_found();
      }
      if download.bytes.blob_len.is_none() {
        return not_found();
      }
      serve_bytes(
        download,
        "inline",
        DOCUMENT_VIEW_CONTENT_SECURITY_POLICY,
      )
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `DELETE /api/attachments/{id}` (`attachment-routes.ts:631-658`):
/// soft delete — bytes and metadata stay; only `deleted_at` changes.
pub(crate) async fn soft_delete_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::soft_delete_attachment(&state.db, &id).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `POST /api/attachments/{id}/restore` (`attachment-routes.ts:661-687`).
pub(crate) async fn restore_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
) -> Response {
  match service::restore_attachment(&state.db, &id).await {
    Ok(Some(record)) => {
      Json(json!({"attachment": service::to_response_value(&record)})).into_response()
    }
    Ok(None) => not_found(),
    Err(_) => internal_error_response(),
  }
}

/// `DELETE /api/attachments/{id}/permanent?confirm=permanent`
/// (`attachment-routes.ts:694-717`): irreversible purge. The query
/// parameter is a deliberate speed bump checked before the lookup, as
/// in Bun.
pub(crate) async fn permanent_delete_attachment(
  State(state): State<Arc<AppState>>,
  Path(id): Path<String>,
  req: Request<Body>,
) -> Response {
  if query_first(req.uri().query(), "confirm").as_deref() != Some("permanent") {
    return json_error_with_code(
      StatusCode::BAD_REQUEST,
      "Confirmation required",
      "confirmation_required",
    );
  }
  match service::permanent_delete_attachment(&state.db, &id).await {
    Ok(true) => Json(json!({"ok": true})).into_response(),
    Ok(false) => not_found(),
    Err(_) => internal_error_response(),
  }
}

// ---------------------------------------------------------------------------
// Router (mounted by `http/router.rs` under `/api/attachments`)
// ---------------------------------------------------------------------------

/// The attachments router (`app.route('/api/attachments', …)`,
/// `app.ts:286`). `POST /` (upload) and `GET /{id}/markdown` are
/// deliberately unmounted — Phase 7 — so they fall through to the
/// router `notFound` body, asserted in tests.
pub fn attachments_router() -> Router<Arc<AppState>> {
  Router::new()
    .route("/", get(list_attachments).fallback(method_not_found))
    .route("/trash", get(list_trash).fallback(method_not_found))
    .route(
      "/{id}",
      get(download_attachment)
        .delete(soft_delete_attachment)
        .fallback(method_not_found),
    )
    .route("/{id}/view", get(view_attachment).fallback(method_not_found))
    .route(
      "/{id}/text",
      get(get_attachment_text).fallback(method_not_found),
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
