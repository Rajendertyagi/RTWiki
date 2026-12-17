//! `ParseLimits` — Bun's enforced ceilings, defined once in `core::config`.

use crate::core::config;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Resource ceilings for one parse. Defaults are Bun's production values
/// (`DOCUMENT_RESOURCE_LIMITS`, `document-detect.ts:112-117`, plus the
/// 100 MiB upload ceiling Bun enforces at the route body limit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseLimits {
  /// Input size cap in bytes (100 MiB).
  pub max_input_bytes: u64,
  /// ZIP decompressed-size ceiling in bytes (512 MiB).
  pub max_uncompressed_bytes: u64,
  /// ZIP entry-count ceiling (10,000).
  pub max_zip_entries: usize,
  /// Table-cell ceiling (1,000,000).
  pub max_table_cells: usize,
  /// Extracted-text source cap in UTF-16 code units (100,000).
  pub max_text_source_chars: usize,
  /// Hard parse deadline. Enforced by killing the worker process (Phase 6
  /// §6.3), never by a cooperative timer alone.
  pub deadline: Duration,
}

impl Default for ParseLimits {
  fn default() -> Self {
    ParseLimits {
      max_input_bytes: config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES,
      max_uncompressed_bytes: config::DOCUMENT_MAX_UNCOMPRESSED_BYTES,
      max_zip_entries: config::DOCUMENT_MAX_ZIP_ENTRIES,
      max_table_cells: config::DOCUMENT_MAX_TABLE_CELLS,
      max_text_source_chars: config::MAX_TEXT_SOURCE_CHARS,
      deadline: Duration::from_millis(config::DOCUMENT_PARSE_TIMEOUT_MS),
    }
  }
}
