//! Backup and restore canonical types (Phase 8 Round A).
//!
//! Faithful port of the type surface shared by
//! `src/server/backup/backup-service.ts` and
//! `src/server/backup/validation.ts`, plus the JSON shapes the backup
//! routes return:
//!
//! - [`BackupSlot`] mirrors the `BackupSlot` union of
//!   `BACKUP_SLOTS` (`src/shared/constants/index.ts:444-446`); the list
//!   itself stays in `core/config.rs` as the single source of truth.
//! - [`BackupFailure`] / [`BackupOutcome`] mirror `BackupFailure` /
//!   `BackupOutcome` (`backup-service.ts:51-59`): a classified failure
//!   reason, never prose, so the UI can resolve it through its own text
//!   dictionary.
//! - [`BackupValidationReason`] mirrors `BACKUP_VALIDATION_REASONS`
//!   (`src/shared/constants/index.ts:497-507`). `mid-migration-attachments`
//!   is part of the type on the Bun side but is produced by the backup
//!   service's refusal, not by file validation; the variant is kept so
//!   the reason vocabulary has one definition.
//! - [`ValidationOutcome`] / [`InspectOutcome`] mirror `ValidationOutcome`
//!   (`validation.ts:34-36`) and the `inspectBackup` return type
//!   (`restore-service.ts:110-120`), including the path-containment
//!   refusal the inspect route returns verbatim.
//!
//! JSON is hand-written to keep Bun's key order (the `preserve_order`
//! serde_json feature does the rest).

mod outcome;
mod slot;
mod validation;

/// `rtwiki-backup-` — the period name is the filename
/// (`BACKUP_FILENAME_PREFIX`, `src/shared/constants/index.ts:474`).
pub use crate::core::config::BACKUP_FILENAME_PREFIX;
/// `.partial` on the in-progress file (`BACKUP_PARTIAL_SUFFIX`,
/// `src/shared/constants/index.ts:471`).
pub use crate::core::config::BACKUP_PARTIAL_SUFFIX;
pub use outcome::{BackupFailure, BackupOutcome, InspectOutcome, ValidationOutcome};
pub use slot::{BackupSlot, BackupSlotFile, BackupSnapshotFile};
pub use validation::{path_for_json, BackupCandidate, BackupValidationReason};

#[cfg(test)]
mod tests;
