//! The restore control ledger (ADR-061, plan Â§3.4/Â§7.5).
//!
//! One minimal SQLite database in `data/` holds restore operation state and
//! history: a single operation table, short-lived connections and no
//! long-running worker. It replaces the two JSON records (`restore-journal.json`
//! and `restore-operations.json`) and is what the native restore path uses; it
//! stores operational metadata only (ids, filenames, generations, sizes,
//! hashes) and never notes, attachments or other user content.
//!
//! Durability: `WAL` with `synchronous = FULL`. In the pinned SQLite Windows
//! VFS the directory-sync request is ignored, so `DELETE + synchronous = EXTRA`
//! cannot deliver its extra directory guarantee here; WAL + FULL is SQLite's
//! documented stronger transaction durability. Every connection is opened by
//! [`open_control_connection`] and the setting is verified, never assumed.
//!
//! Fail closed: a ledger that exists but cannot be read, carries an unknown
//! schema version, or is only partially initialized is
//! [`ControlLedgerRead::Unusable`] or [`ControlLedgerRead::Uninitialized`] -
//! it is never silently reset to empty history. A missing file is genuinely
//! absent history ([`ControlLedgerRead::Absent`]); it is created only by an
//! explicit initialization ([`ControlLedger::init_new`] or
//! [`ControlLedger::open`]), never by a reader or by admission -
//! [`ControlLedger::open_existing`] refuses a missing ledger.

mod connection;
mod settlement;
mod store;
#[cfg(test)]
mod tests;
mod types;
mod validation;

#[cfg(test)]
pub(crate) use connection::latch_write_failure_for_test;
pub(crate) use connection::latched_write_failure;
pub use connection::open_control_connection;
pub use store::ControlLedger;
pub use types::{
  ControlLedgerRead, ControlLedgerSnapshot, ExecutionPhase, LedgerStage, LedgerWriteError,
  ManifestEntry, RestoreOperationRecord,
};
pub(crate) use validation::is_bare_name;
pub use validation::{inspect_control_ledger, inspect_control_ledger_offline};

use crate::core::config::RESTORE_CONTROL_FILENAME;
use std::path::{Path, PathBuf};

/// `data/restore-control.sqlite`.
pub fn control_ledger_path(data_dir: &Path) -> PathBuf {
  data_dir.join(RESTORE_CONTROL_FILENAME)
}
