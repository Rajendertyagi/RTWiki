//! Database layer: pragmas, migrations, offline inspection/admission, the
//! single-writer worker thread, and the shutdown checkpoint.

pub mod admission;
pub mod checkpoint;
pub mod inspect;
pub mod migrations;
pub mod pragmas;
pub mod tx;
pub mod worker;

pub use admission::{
  admit_connection, admit_database, classify_connection, classify_database, enforce_admission,
  AdmissionClassification, AdmissionPolicy,
};
pub use checkpoint::{full_save_to_main_file, FullSaveResult};
pub use inspect::{
  cleanup_stale_inspect_dirs, open_for_inspection, InspectConnection, InspectOpen,
};
pub use migrations::{required_migration_names, run_migrations};
pub use pragmas::{apply_pragmas, check_integrity, ensure_storage_pragmas};
pub use tx::with_immediate_tx;
pub use worker::{CloseResult, DbWorker, DetachedWait, LifecycleState};
