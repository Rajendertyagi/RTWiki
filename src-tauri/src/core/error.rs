//! Typed errors for the core (config / database / logging) plus the one
//! HTTP mapping every later phase shares (plan §2.2 `core/error.rs`).
//!
//! Bun answers failures in exactly three shapes, and this module is the
//! single Rust home for all of them:
//!
//! - the app-wide `onError` / `internalErrorResponse` shape
//!   (`src/server/app.ts:397-400`, `src/server/utils/shared.ts:46-54`):
//!   `500 {"error":"Internal server error","code":"internal_error"}` — the detail is logged by the
//!   caller, never returned, so no SQLite/parser internals leak;
//! - the route-level typed shapes (`src/server/routes/pages.ts`):
//!   validation `400 {"error": <message>, "code":"invalid_request"}`, hierarchy
//!   `{"error": <message>, "code": <ApiErrorCode>}` at the error's own status, version conflict
//!   `409` with [`PAGE_VERSION_CONFLICT_MESSAGE`] and `"code":"version_conflict"`, and recovery expiry
//!   `410 {"error": <message>, "code":"recovery_data_expired"}`;
//! - the guard/reader shapes owned by `http/middleware` (403 forbidden,
//!   415/413/400 JSON-body refusals), built with [`json_error`] /
//!   [`json_error_with_code`] so the bodies cannot drift.
//!
//! [`PageError`](crate::features::pages::models::PageError) mapping lives
//! in `http/mod.rs` (the one HTTP layer that knows both the pages slice
//! and Axum); it delegates to the helpers here.

use axum::{
  http::StatusCode,
  response::{IntoResponse, Response},
  Json,
};
use thiserror::Error;

/// Result alias for core operations.
pub type Result<T> = std::result::Result<T, CoreError>;

/// Errors from configuration, database startup/migrations, the DB worker
/// and checkpointing. Logging itself never returns an error (it degrades
/// to a terminal warning), but a `Logging` variant is kept for callers
/// that construct a logger from a path.
#[derive(Debug, Error)]
pub enum CoreError {
  /// Configuration / runtime-path resolution failed.
  #[error("config error: {0}")]
  Config(String),

  /// A rusqlite/SQLite failure.
  #[error("database error: {0}")]
  Database(#[from] rusqlite::Error),

  /// A migration failed in a way that is not a raw SQLite error
  /// (e.g. row-count changed during an attachments rebuild).
  #[error("migration error: {0}")]
  Migration(String),

  /// Startup integrity check did not report a single `ok` row.
  #[error("database integrity check failed: {0}")]
  IntegrityFailed(String),

  /// A job was submitted after the DB worker shut down, or the worker
  /// thread died before answering. Typed, never a panic.
  #[error("database worker is shut down")]
  WorkerShutdown,

  /// A bounded close did not finish in time, so the worker thread still owns
  /// the connection. Reopening (or moving the database file) would race it.
  #[error("database worker did not close in time: {0}")]
  WorkerNotClosed(String),

  /// Filesystem failure outside SQLite (e.g. reading a legacy
  /// attachment file during the 007 backfill is handled per-row and
  /// does not use this variant; path creation at startup does).
  #[error("io error: {0}")]
  Io(#[from] std::io::Error),

  /// Logging construction/configuration failure.
  #[error("logging error: {0}")]
  Logging(String),
}

/// The most specific message in an error's `source` chain, for the log only.
/// Feature error types keep a stable, generic `Display` at the service
/// boundary (`PageError::Database` is "Internal server error"), while the
/// useful detail (SQLite text, worker state) lives at the end of the chain;
/// walking it records that detail without ever changing a response body.
pub fn error_detail(err: &dyn std::error::Error) -> String {
  let mut detail = err;
  while let Some(source) = detail.source() {
    detail = source;
  }
  detail.to_string()
}

/// Alias matching the plan's `AppError` name (§2.2). Phase 4 adds the
/// HTTP mapping for this same type rather than introducing a second one.
pub type AppError = CoreError;

/// What the user is told when a write is rejected because the page moved
/// on (`PAGE_VERSION_CONFLICT_MESSAGE`, `src/server/routes/pages.ts:62-63`).
/// Nothing was stored, so the text they typed is still in the editor.
pub const PAGE_VERSION_CONFLICT_MESSAGE: &str = "This page was changed in another tab or window, so your changes were not saved. Copy your text, then reload the page and add it again.";

/// Standard JSON error envelope emitted by every non-exempt API route.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApiErrorEnvelope {
  pub error: String,
  pub code: ApiErrorCode,
}

impl ApiErrorEnvelope {
  pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
    Self {
      error: message.into(),
      code,
    }
  }
}

/// Builds a standard `{ "error": <message>, "code": <code> }` response at
/// `status` using Serde and Axum `IntoResponse`.
pub fn json_error(status: StatusCode, code: ApiErrorCode, message: &str) -> Response {
  (status, Json(ApiErrorEnvelope::new(code, message))).into_response()
}

/// Alias matching existing `{ message, code }` call sites, requiring a typed
/// [`ApiErrorCode`].
pub fn json_error_with_code(status: StatusCode, message: &str, code: ApiErrorCode) -> Response {
  json_error(status, code, message)
}

/// The one generic 500 body (`internalErrorResponse`, `utils/shared.ts:53`;
/// app-wide `onError`, `app.ts:399`).
pub fn internal_error_response() -> Response {
  json_error(
    StatusCode::INTERNAL_SERVER_ERROR,
    ApiErrorCode::InternalError,
    "Internal server error",
  )
}

/// The 403 cross-origin refusal (`app.ts:236,239`).
pub fn forbidden_response() -> Response {
  json_error(StatusCode::FORBIDDEN, ApiErrorCode::Forbidden, "Forbidden")
}

/// Stable machine-readable error codes shared between the Rust HTTP layer
/// and TypeScript frontend (`src/shared/contracts/errors.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
  Forbidden,
  NotFound,
  MethodNotAllowed,
  InvalidRequest,
  UnsupportedMediaType,
  PayloadTooLarge,
  RateLimited,
  VersionConflict,
  RecoveryDataExpired,
  InternalError,
  ServiceUnavailable,
  ConfirmationRequired,
  TooLarge,
  WrongMediaType,
  NoFile,
  Empty,
  UnsupportedType,
  SvgNotSupported,
  TooManyPixels,
  ExtractFailed,
  LegacyOffice,
  PasswordProtected,
  UnsupportedSource,
  InvalidField,
  TextTooLong,
  ConversionFailed,
  ParentNotFound,
  BytesUnavailable,
  LegacyViewOnly,
  Internal,
}

impl ApiErrorCode {
  pub const ALL: &'static [Self] = &[
    Self::Forbidden,
    Self::NotFound,
    Self::MethodNotAllowed,
    Self::InvalidRequest,
    Self::UnsupportedMediaType,
    Self::PayloadTooLarge,
    Self::RateLimited,
    Self::VersionConflict,
    Self::RecoveryDataExpired,
    Self::InternalError,
    Self::ServiceUnavailable,
    Self::ConfirmationRequired,
    Self::TooLarge,
    Self::WrongMediaType,
    Self::NoFile,
    Self::Empty,
    Self::UnsupportedType,
    Self::SvgNotSupported,
    Self::TooManyPixels,
    Self::ExtractFailed,
    Self::LegacyOffice,
    Self::PasswordProtected,
    Self::UnsupportedSource,
    Self::InvalidField,
    Self::TextTooLong,
    Self::ConversionFailed,
    Self::ParentNotFound,
    Self::BytesUnavailable,
    Self::LegacyViewOnly,
    Self::Internal,
  ];

  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Forbidden => "forbidden",
      Self::NotFound => "not_found",
      Self::MethodNotAllowed => "method_not_allowed",
      Self::InvalidRequest => "invalid_request",
      Self::UnsupportedMediaType => "unsupported_media_type",
      Self::PayloadTooLarge => "payload_too_large",
      Self::RateLimited => "rate_limited",
      Self::VersionConflict => "version_conflict",
      Self::RecoveryDataExpired => "recovery_data_expired",
      Self::InternalError => "internal_error",
      Self::ServiceUnavailable => "service_unavailable",
      Self::ConfirmationRequired => "confirmation_required",
      Self::TooLarge => "too_large",
      Self::WrongMediaType => "wrong_media_type",
      Self::NoFile => "no_file",
      Self::Empty => "empty",
      Self::UnsupportedType => "unsupported_type",
      Self::SvgNotSupported => "svg_not_supported",
      Self::TooManyPixels => "too_many_pixels",
      Self::ExtractFailed => "extract_failed",
      Self::LegacyOffice => "legacy_office",
      Self::PasswordProtected => "password_protected",
      Self::UnsupportedSource => "unsupported_source",
      Self::InvalidField => "invalid_field",
      Self::TextTooLong => "text_too_long",
      Self::ConversionFailed => "conversion_failed",
      Self::ParentNotFound => "parent_not_found",
      Self::BytesUnavailable => "bytes_unavailable",
      Self::LegacyViewOnly => "legacy_view_only",
      Self::Internal => "internal",
    }
  }

  /// Parses a known wire error code string into its typed [`ApiErrorCode`].
  pub fn from_wire(code: &str) -> Option<Self> {
    Self::ALL.iter().copied().find(|c| c.as_str() == code)
  }
}

/// The router `notFound` body (`app.ts:402`).
pub fn not_found_response() -> Response {
  json_error(StatusCode::NOT_FOUND, ApiErrorCode::NotFound, "Not found")
}

/// Shared wrong-method fallback for routers that answer 404 JSON on unmatched
/// method+path (Bun has no 405 outside diagnostics).
pub(crate) async fn method_not_found() -> Response {
  not_found_response()
}

impl IntoResponse for CoreError {
  /// Every core failure is an internal error at the HTTP boundary: the
  /// detail (SQLite text, paths, worker state) is for the log, exactly as
  /// Bun's catch-alls answer a generic 500. Callers that log the detail
  /// do so before converting (see `internalErrorResponse`).
  fn into_response(self) -> Response {
    internal_error_response()
  }
}
