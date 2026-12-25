//! Headless backend lifecycle (Group C persistent coordinator) — startup
//! maintenance order and the single persistent shutdown coordinator task,
//! without Tauri.
//!
//! # Startup order
//!
//! 1. Running-copy probe (`bootstrap.ts:287-345`): if another RTWiki answers
//!    `/health`, start nothing and return its URL.
//! 2. Runtime directories (`data/`, `data/attachments/`, `data/backups/`).
//! 3. Crash marker (`clean-exit`): report once if leftover, then clear.
//! 4. Sweep leftover backup `.partial` files.
//! 5. Recovery prune + trashed-attachment purge (one guarded step).
//! 6. Unreferenced-attachment reclaim.
//! 7. Install `ShutdownIntent`'s `AdmissionCloser` (`restore_gate` +
//!    `backup_gate`) and consume any prior intent **before** starting the
//!    backup schedule (`GC-H4`), then start the backup schedule and spawn the
//!    single persistent shutdown coordinator task.
//!
//! # Fixed shutdown order (§7.4 / Group C)
//!
//! 0. If startup recovery is active, hold `Pending(StartupRecovery)` with no
//!    deadline until `startup_recovery.end()` fires.
//! 1. Close restore + backup admission atomically and await verified restore
//!    settlement (`GatePhase::Settled` / `Idle { .. }`, `blocking_active == 0`,
//!    handle slot drained).
//! 2. Flush shell settings (window geometry) unless restore already closed
//!    `DbWorker`.
//! 3. Stop backup schedule and await its timer tasks (`Pending(BackupDraining)`).
//! 4. Acquire shared `restart_lock` and stop accepting HTTP connections
//!    (`ListenerStopResult`, preserving errors/panics — `GC-M1`).
//! 5. Await admitted backup owners (interrupting `VACUUM`) -> acquire backup
//!    lease -> wait `vacuum_running == 0`.
//! 6. Close `DbWorker` (`Pending(DbWorkerDetached)` woken via
//!    `WorkerCore::lifecycle_changed` — `GC-H1`, `GC-H5`).
//! 7. Retire parser worker pool (`in_flight == 0 && idle == 0 && spawned ==
//!    reaped` — `GC-H2`).
//! 8. Settle any remaining listener serve tasks (`Pending(ListenerDraining)`).
//! 9. Classify final-generation exit (`Clean` vs `Recoverable`) and remove or
//!    preserve the clean-exit marker.
//! 10. Publish `Finished(StopServer)` (logger open) or close logger and
//!     atomically commit `Finished(Quit)` / `Finished(Restart)` (`GC-H6`).

mod coordinator;
mod start;
mod types;

pub use types::{
  FlushShellSettings, Lifecycle, LifecycleOptions, ListenerStopResult, PendingReason,
  RetireParserPool, ShutdownExitClass, ShutdownOutcome, ShutdownState, ShutdownWait,
  StartupOutcome, StartupRecoveryGate, StartupReport, StopAccepting,
};
