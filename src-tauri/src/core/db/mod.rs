//! Database layer: pragmas, migrations, the single-writer worker thread
//! and the shutdown checkpoint. See each submodule for its Bun source.

pub mod checkpoint;
pub mod migrations;
pub mod pragmas;
pub mod tx;
pub mod worker;

pub use checkpoint::{full_save_to_main_file, FullSaveResult};
pub use migrations::{required_migration_names, run_migrations};
pub use pragmas::{apply_pragmas, check_integrity, ensure_storage_pragmas};
pub use tx::with_immediate_tx;
pub use worker::{CloseResult, DbWorker, DetachedWait, LifecycleState};
