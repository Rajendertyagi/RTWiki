//! Minimal typed errors for the Phase 2 core (config / database / logging).
//!
//! Phase 4 owns the HTTP mapping (`IntoResponse`); this module deliberately
//! has no Axum dependency. One enum, `CoreError`, is the single error type
//! services return in this phase.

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

  /// Filesystem failure outside SQLite (e.g. reading a legacy
  /// attachment file during the 007 backfill is handled per-row and
  /// does not use this variant; path creation at startup does).
  #[error("io error: {0}")]
  Io(#[from] std::io::Error),

  /// Logging construction/configuration failure.
  #[error("logging error: {0}")]
  Logging(String),
}

/// Alias matching the plan's `AppError` name (§2.2). Phase 4 will add the
/// HTTP mapping for this same type rather than introducing a second one.
pub type AppError = CoreError;
