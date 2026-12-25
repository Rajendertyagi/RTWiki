//! The restore admission and settlement gate (`P2-T6`, Group A, plan Â§8/Â§9.2).
//!
//! One process-wide gate owns restore admission, the active restore operation
//! and settlement ownership in one `std::sync::Mutex<GateState>`:
//!
//! - **Admission is `Running` or `Stopped` only** (no `Quiescing`).
//! - **Native settlement ownership never releases on `Drop`.** A native task
//!   claims admission through [`RestoreGate::try_acquire`], which sets
//!   `settlement_owned` and publishes [`GatePhase::Restoring`] in the same
//!   critical section. Dropping [`RestoreGuard`] for a native owner (including
//!   task unwind/cancellation) never clears `settlement_owned`, `in_restore` or
//!   `GatePhase`; only explicit release (`settle_and_release` / `release_to_idle`)
//!   or four-case ledger reconciliation releases ownership. Legacy `acquire()`
//!   permits (`settlement_owner: false`) keep plain permit-drop semantics until
//!   `perform.rs` is deleted at Activation Cleanup.
//! - **Every `GatePhase` write happens under the `GateState` lock.** The private
//!   `publish_locked` helper takes `&GateState`, so callers must hold the lock
//!   when `send_replace` runs (`NEW-8`).
//! - **One handle slot, never double-polled.** `handle_slot` is a
//!   `tokio::sync::Mutex<Option<JoinHandle<()>>>`. Lock order with `GateState`
//!   is `handle slot -> GateState` (never reversed). A handle is removed from
//!   the slot before awaiting it (never put back after `Ready`) or joined in
//!   place and removed synchronously upon completion. An unreconciled panicked
//!   handle is never dropped by registration.

mod admission;
mod shutdown;
#[cfg(test)]
mod tests;
mod types;

#[cfg(test)]
pub(crate) use admission::install_post_slot_release_barrier;
pub use types::{
  GatePhase, RestoreAdmission, RestoreBlockingGuard, RestoreGate, RestoreGuard,
  RestoreObserveResult, RestoreRefused, RestoreStillRunning, ShutdownBarrier, SwapGuard,
};

use std::sync::OnceLock;

pub fn restore_gate() -> &'static RestoreGate {
  static GATE: OnceLock<RestoreGate> = OnceLock::new();
  GATE.get_or_init(RestoreGate::new)
}
