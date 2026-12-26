//! The observable restore operation: stage machine, in-memory handle, and
//! the durable control-ledger record (ADR-061).
//!
//! The control ledger (`data/restore-control.sqlite`) is the single durable
//! operation record for the native restore path.

mod lifecycle;
mod recovery;
mod registry;
mod state;
#[cfg(test)]
mod tests;

pub use lifecycle::{accept_restore_operation, finish_restore_operation};
pub(crate) use lifecycle::{
  accept_restore_operation_with_lease, finish_restore_operation_with_lease,
};
#[cfg(test)]
pub(crate) use lifecycle::{finish_restore_operation_on, install_terminal_write_hook};
pub use recovery::reconcile_interrupted_restore;
pub(crate) use recovery::reconcile_interrupted_restore_with_shutdown;
#[cfg(test)]
pub(crate) use registry::is_history_unavailable;
pub(crate) use registry::record_completed_status;
pub use registry::{
  admission_restore_ready, disable_restores, latest_completed_restore_status,
  ledger_restore_status, live_restore_status, read_restore_status_bounded,
};
pub use state::{
  BeginRestoreError, JournalWorkerState, RestoreOperation, RestoreOperationStatus,
  RestoreOperationWireStatus, RestoreSettlement, RestoreStage, RestoreStatusRead,
};
