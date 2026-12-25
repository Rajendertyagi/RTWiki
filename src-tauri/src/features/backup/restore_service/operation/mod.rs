//! The observable restore operation: stage machine, in-memory supervisor
//! handle, and the durable control-ledger record (ADR-061).
//!
//! The control ledger (`data/restore-control.sqlite`) is the single durable
//! operation record for both the legacy swap path and the native restore path.
//! The JSON journal/operations files are not used. A restore that has not been
//! activated in the route still records through this same ledger so there is no
//! second record system.

mod lifecycle;
mod recovery;
mod registry;
mod state;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use lifecycle::{
  accept_restore_operation, finish_restore_operation_on, install_terminal_write_hook,
};
pub(crate) use lifecycle::{
  accept_restore_operation_with_lease, finish_restore_operation_with_lease,
};
pub use lifecycle::{
  begin_restore_operation, begin_restore_operation_with_candidate, finish_restore_operation,
};
pub use recovery::reconcile_interrupted_restore;
#[cfg(test)]
pub(crate) use registry::is_history_unavailable;
pub(crate) use registry::record_completed_status;
pub use registry::{disable_restores, ledger_restore_status, live_restore_status};
pub use state::{
  BeginRestoreError, JournalWorkerState, RestoreOperation, RestoreOperationStatus,
  RestoreSettlement, RestoreStage,
};
