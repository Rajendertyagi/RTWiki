//! Errors — Bun refusal codes, never library error strings.

use thiserror::Error;

use super::types::RefusalDetail;

/// A typed parse refusal. The first five variants map 1:1 onto Bun's
/// `DocumentRejectionReason` / `conversion_failed`; the last three are
/// internal transport/coverage states that still map onto Bun codes for
/// callers (see `rejection_reason`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DocumentParseError {
  #[error("empty")]
  Empty,
  #[error("unsupported_type")]
  UnsupportedType,
  #[error("legacy_office")]
  LegacyOffice,
  #[error("password_protected")]
  PasswordProtected,
  #[error("extract_failed")]
  ExtractFailed { detail: RefusalDetail },
  #[error("conversion_failed")]
  ConversionFailed,
  /// No registered parser supports this format. Internal only; every
  /// allowlisted format has a registered parser as of Round B.
  #[error("unsupported parser: {parser_id}")]
  UnsupportedParser { parser_id: String },
  /// The worker process exceeded the deadline and was killed. Internal
  /// transport state; maps to Bun's `extract_failed`/`timeout`.
  #[error("worker timeout")]
  WorkerTimeout,
  /// The worker process could not be spawned or its reply was unreadable.
  /// Internal transport state; maps to Bun's `extract_failed`/`malformed`.
  #[error("worker failed: {0}")]
  WorkerFailed(String),
}

impl DocumentParseError {
  /// Bun's stable rejection-reason string for this refusal.
  pub fn rejection_reason(&self) -> &'static str {
    match self {
      DocumentParseError::Empty => "empty",
      DocumentParseError::UnsupportedType => "unsupported_type",
      DocumentParseError::LegacyOffice => "legacy_office",
      DocumentParseError::PasswordProtected => "password_protected",
      DocumentParseError::ExtractFailed { .. } => "extract_failed",
      DocumentParseError::ConversionFailed => "conversion_failed",
      // UnsupportedParser surfaces as unsupported_type on the wire; this
      // is a boundary-internal mapping, not Bun parity.
      DocumentParseError::UnsupportedParser { .. } => "unsupported_type",
      DocumentParseError::WorkerTimeout => "extract_failed",
      DocumentParseError::WorkerFailed(_) => "extract_failed",
    }
  }

  /// Bun's refusal detail, when this refusal carries one.
  pub fn refusal_detail(&self) -> Option<RefusalDetail> {
    match self {
      DocumentParseError::ExtractFailed { detail } => Some(*detail),
      DocumentParseError::WorkerTimeout => Some(RefusalDetail::Timeout),
      DocumentParseError::WorkerFailed(_) => Some(RefusalDetail::Malformed),
      _ => None,
    }
  }

  pub fn limit_exceeded() -> Self {
    DocumentParseError::ExtractFailed {
      detail: RefusalDetail::LimitExceeded,
    }
  }

  pub fn malformed() -> Self {
    DocumentParseError::ExtractFailed {
      detail: RefusalDetail::Malformed,
    }
  }
}
