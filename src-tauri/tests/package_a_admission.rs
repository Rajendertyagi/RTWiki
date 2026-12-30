//! Package A end-to-end acceptance tests (gates G2, G4, G6, G8, H05):
//!
//! - G2: Legacy database rejection leaves `rtwiki.sqlite` byte-identical,
//!   creates no `-wal`/`-shm`/`-journal` sidecars, and creates no
//!   `restore-control.sqlite`.
//! - H05: Baseline migration history with missing or altered schema is refused
//!   without mutating disk state; 0-byte DB initializes under `CreateOrOpen`
//!   but is refused under `ExistingBaselineOnly` / `reopen_fenced`.
//! - G4 / H02: `resolve_port_from_db` resolves the persisted `server.port`
//!   (including across an active WAL after an unclean shutdown) and binds it.
//! - G6 / F07: Unresolved restore control-ledger state takes precedence over
//!   live-database port probing and baseline admission (`RecoveryRequired`).
//! - G8: Quiescent Windows inspection uses 0 copies; hot-WAL inspection uses
//!   1 private copy, leaves originals byte-identical, and cleans up on drop.

mod common;

use rtwiki_lib::core::config::RuntimePaths;
use rtwiki_lib::core::db::admission::{admit_database, AdmissionPolicy};
use rtwiki_lib::core::db::inspect::{main_db_copy_count, open_for_inspection, InspectOpen};
use rtwiki_lib::core::db::migrations::{run_migrations, MIGRATION_NAMES};
use rtwiki_lib::core::db::pragmas::apply_pragmas;
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::backup::restore_service::{
  inspect_control_ledger_offline, ControlLedger, ControlLedgerRead, LedgerStage,
  RestoreOperationRecord, RESTORE_PARTIAL_FILENAME,
};
use rtwiki_lib::shell::backend::{start_backend, BackendError, BackendOptions, BackendStart};
use rtwiki_lib::shell::lifecycle::{Lifecycle, ShutdownWait};
use rtwiki_lib::shell::startup::probe_port;
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::net::TcpListener;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

const CONTROL_LEDGER_FILENAME: &str = "restore-control.sqlite";

/// Serializes `end_to_end_startup_copy_counts_match_g8_budget` (writer) against
/// other tests in this binary that trigger hot-WAL private copies (readers) so
/// the process-wide `main_db_copy_count()` delta is deterministic under parallel
/// `cargo test`.
fn copy_count_gate() -> &'static tokio::sync::RwLock<()> {
  static GATE: OnceLock<tokio::sync::RwLock<()>> = OnceLock::new();
  GATE.get_or_init(|| tokio::sync::RwLock::new(()))
}
const INDEX_HTML: &str =
  "<!DOCTYPE html><html><head><title>RTWiki</title></head><body><div id=\"root\"></div></body></html>";
const DEFAULT_THEME: &str =
  r#"{"schemaVersion":1,"id":"default","name":"Test","primaryColor":"blue"}"#;

fn sha256_file(path: &Path) -> String {
  let bytes = std::fs::read(path).expect("read file for sha256");
  let digest = Sha256::digest(&bytes);
  digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn make_paths(temp: &common::TempDir) -> RuntimePaths {
  let base = temp.join("app");
  std::fs::create_dir_all(base.join("data")).expect("data dir");
  let paths = RuntimePaths::from_base(&base, true);
  std::fs::create_dir_all(paths.frontend_dist_dir.join("themes")).expect("themes dir");
  std::fs::write(paths.frontend_dist_dir.join("index.html"), INDEX_HTML).expect("index");
  std::fs::write(
    paths.frontend_dist_dir.join("themes").join("default.json"),
    DEFAULT_THEME,
  )
  .expect("theme");
  paths
}

fn free_loopback_port() -> u16 {
  let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
  listener.local_addr().expect("local addr").port()
}

fn test_options(port: u16, resolve_port_from_db: bool) -> BackendOptions {
  BackendOptions {
    host: "127.0.0.1".to_string(),
    port,
    resolve_port_from_db,
    schedule_check_interval: Some(Duration::from_secs(60)),
    schedule_kickoff: Some(Duration::from_secs(60)),
    ..BackendOptions::default()
  }
}

fn seed_baseline_db(path: &Path) {
  let mut conn = Connection::open(path).expect("open db");
  apply_pragmas(&conn).expect("apply pragmas");
  run_migrations(&mut conn, common::test_logger().as_ref()).expect("run baseline migration");
  let _: (i64, i64, i64) = conn
    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
      Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .expect("checkpoint");
  drop(conn);
  let _ = std::fs::remove_file(format!("{}-wal", path.display()));
  let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn legacy_database_is_rejected_without_mutating_files_or_creating_control_ledger() {
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);

  // Seed a legacy-history database (old 001_create_pages migration row).
  {
    let conn = Connection::open(&paths.database_path).expect("create legacy db");
    conn
      .execute_batch(
        "CREATE TABLE _migrations (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           name TEXT NOT NULL UNIQUE,
           applied_at TEXT NOT NULL DEFAULT (datetime('now'))
         );
         INSERT INTO _migrations (name) VALUES ('001_create_pages');
         CREATE TABLE pages (id TEXT PRIMARY KEY, title TEXT NOT NULL);",
      )
      .expect("seed legacy schema");
  }
  let before_hash = sha256_file(&paths.database_path);
  let wal_path = format!("{}-wal", paths.database_path.display());
  let shm_path = format!("{}-shm", paths.database_path.display());
  let journal_path = format!("{}-journal", paths.database_path.display());
  let ledger_path = paths.data_dir.join(CONTROL_LEDGER_FILENAME);

  let failure = match start_backend(&paths, test_options(0, true)).await {
    Ok(_) => panic!("legacy database must be refused by Package A admission"),
    Err(f) => f,
  };
  assert!(
    matches!(failure.error, BackendError::Database(_)),
    "expected BackendError::Database, got {:?}",
    failure.error
  );
  assert_eq!(
    sha256_file(&paths.database_path),
    before_hash,
    "legacy database bytes must be untouched after refusal"
  );
  assert!(!Path::new(&wal_path).exists(), "no -wal created on refusal");
  assert!(!Path::new(&shm_path).exists(), "no -shm created on refusal");
  assert!(
    !Path::new(&journal_path).exists(),
    "no -journal created on refusal"
  );
  assert!(
    !ledger_path.exists(),
    "restore-control.sqlite must not be created on legacy refusal"
  );
}

#[tokio::test]
async fn baseline_history_with_altered_schema_is_rejected_without_mutation() {
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);
  seed_baseline_db(&paths.database_path);

  // Tamper with schema while keeping `_migrations = ['001_initial']`.
  {
    let conn = Connection::open(&paths.database_path).expect("open baseline db");
    conn
      .execute_batch("DROP TABLE page_links; PRAGMA wal_checkpoint(TRUNCATE);")
      .expect("drop page_links");
  }
  let _ = std::fs::remove_file(format!("{}-wal", paths.database_path.display()));
  let _ = std::fs::remove_file(format!("{}-shm", paths.database_path.display()));
  let before_hash = sha256_file(&paths.database_path);

  let failure = match start_backend(&paths, test_options(0, false)).await {
    Ok(_) => panic!("baseline DB with missing table must be refused"),
    Err(f) => f,
  };
  assert!(
    matches!(failure.error, BackendError::Database(_)),
    "expected BackendError::Database, got {:?}",
    failure.error
  );
  assert_eq!(
    sha256_file(&paths.database_path),
    before_hash,
    "altered baseline DB must remain byte-identical on refusal"
  );
  assert!(
    !paths.data_dir.join(CONTROL_LEDGER_FILENAME).exists(),
    "restore-control.sqlite must not be created on schema mismatch refusal"
  );
}

#[tokio::test]
async fn empty_db_initializes_on_create_or_open_but_is_refused_by_existing_only_admission() {
  let temp = common::TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("parent")).expect("mkdir");
  std::fs::write(&db_path, b"").expect("create 0-byte sqlite file");

  // ExistingBaselineOnly refuses 0-byte files.
  let err = admit_database(&db_path, AdmissionPolicy::ExistingBaselineOnly)
    .expect_err("ExistingBaselineOnly must refuse 0-byte database");
  assert!(
    err.to_string().to_lowercase().contains("empty")
      || err.to_string().to_lowercase().contains("baseline"),
    "unexpected error for 0-byte ExistingBaselineOnly: {err}"
  );

  // CreateOrOpen initializes the 0-byte file cleanly into a valid baseline DB.
  let worker = DbWorker::start(db_path.clone(), common::test_logger())
    .await
    .expect("CreateOrOpen must initialize 0-byte database");
  let count: i64 = worker
    .submit(|conn| Ok(conn.query_row("SELECT count(*) FROM _migrations", [], |r| r.get(0))?))
    .await
    .expect("query _migrations");
  assert_eq!(count, MIGRATION_NAMES.len() as i64);
  let close = worker.close(Duration::from_secs(5)).await;
  assert!(close.closed && close.full_save.ok);
}

#[tokio::test]
async fn resolve_port_from_db_reads_configured_port_across_unclean_wal_shutdown() {
  let _copy_guard = copy_count_gate().read().await;
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);
  seed_baseline_db(&paths.database_path);
  let configured_port = free_loopback_port();

  // Write `server.port` in WAL mode and simulate an unclean shutdown by
  // copying the live DB + WAL bytes before closing the writer (so the
  // configured port lives ONLY inside the uncheckpointed `-wal` file).
  let scratch = temp.join("scratch.sqlite");
  std::fs::copy(&paths.database_path, &scratch).expect("copy to scratch");
  {
    let conn = Connection::open(&scratch).expect("open scratch");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA wal_autocheckpoint = 0;",
      )
      .expect("wal mode");
    conn
      .execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('server.port', ?1)",
        rusqlite::params![configured_port.to_string()],
      )
      .expect("update server.port in WAL");
    std::fs::copy(&scratch, &paths.database_path).expect("copy main db");
    std::fs::copy(
      format!("{}-wal", scratch.display()),
      format!("{}-wal", paths.database_path.display()),
    )
    .expect("copy hot wal");
  }

  let started = start_backend(&paths, test_options(8080, true))
    .await
    .expect("start_backend should recover port from hot WAL and start");
  let backend = match started {
    BackendStart::Running(b) => b,
    BackendStart::ExistingInstance { .. } => {
      panic!("expected Running backend, not ExistingInstance")
    }
  };
  assert_eq!(
    backend.current_port(),
    configured_port,
    "backend must bind the port stored in settings (even from hot WAL)"
  );
  let outcome = backend
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

#[tokio::test]
async fn unresolved_control_ledger_takes_precedence_over_live_db_admission() {
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);

  // Put garbage bytes in `rtwiki.sqlite` (which would fail admission) AND
  // record an unresolved restore operation in `restore-control.sqlite`.
  std::fs::write(&paths.database_path, b"not-a-sqlite-file-at-all").expect("write corrupt live");
  let ledger = ControlLedger::init_new(&paths.data_dir).expect("open ledger");
  let preserved_name = "rtwiki.pre-restore-2026-01-01T00-00-00-000Zrtwiki.sqlite";
  let rec = RestoreOperationRecord::accepted(
    "op-pkg-a-precedence".to_string(),
    "gen-orig".to_string(),
    "gen-restored".to_string(),
    None,
    Some(preserved_name.to_string()),
    "2026-01-01T00:00:00.000Z",
  );
  ledger.record_accepted(&rec).expect("insert accepted");
  ledger
    .record_preservation(
      &rec.operation_id,
      preserved_name,
      "0000000000000000000000000000000000000000000000000000000000000000",
      128,
      "2026-01-01T00:00:00.500Z",
    )
    .expect("record preservation");
  ledger
    .update_stage(
      &rec.operation_id,
      LedgerStage::Restoring,
      None,
      "2026-01-01T00:00:00.600Z",
    )
    .expect("mark restoring");

  let failure = match start_backend(&paths, test_options(0, true)).await {
    Ok(_) => panic!("unresolved ledger must block startup with RecoveryRequired"),
    Err(f) => f,
  };
  assert!(
    matches!(failure.error, BackendError::InterruptedRestore(_)),
    "ledger recovery must take precedence over live DB admission; got {:?}",
    failure.error
  );
}

#[test]
fn quiescent_inspection_is_zero_copy_and_hot_wal_leaves_originals_untouched() {
  let _copy_guard = copy_count_gate().blocking_read();
  let temp = common::TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("parent")).expect("mkdir");
  seed_baseline_db(&db_path);

  // Quiescent fast path on Windows: zero copies.
  match open_for_inspection(&db_path) {
    InspectOpen::Ready(insp) => {
      #[cfg(windows)]
      assert!(
        !insp.copied_main_db(),
        "quiescent Windows inspection must not copy the main database"
      );
      let count: i64 = insp
        .conn()
        .query_row("SELECT count(*) FROM _migrations", [], |r| r.get(0))
        .expect("query _migrations");
      assert_eq!(count, MIGRATION_NAMES.len() as i64);
    }
    other => panic!(
      "expected InspectOpen::Ready, got {:?}",
      std::mem::discriminant(&other)
    ),
  }

  // Hot-WAL path: uses 1 private copy, leaves originals byte-identical.
  let scratch = temp.join("scratch-wal.sqlite");
  std::fs::copy(&db_path, &scratch).expect("copy scratch");
  {
    let conn = Connection::open(&scratch).expect("open scratch");
    conn
      .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
      .expect("wal");
    conn
      .execute(
        "INSERT INTO pages (id, title, content) VALUES ('p-wal', 'From WAL', 'body')",
        [],
      )
      .expect("insert in wal");
    std::fs::copy(&scratch, &db_path).expect("copy main");
    std::fs::copy(
      format!("{}-wal", scratch.display()),
      format!("{}-wal", db_path.display()),
    )
    .expect("copy wal");
  }
  let wal_path = Path::new(&format!("{}-wal", db_path.display())).to_path_buf();
  let main_before = sha256_file(&db_path);
  let wal_before = sha256_file(&wal_path);

  match open_for_inspection(&db_path) {
    InspectOpen::Ready(insp) => {
      assert!(
        insp.copied_main_db(),
        "hot-WAL inspection must use private copy"
      );
      let title: String = insp
        .conn()
        .query_row("SELECT title FROM pages WHERE id = 'p-wal'", [], |r| {
          r.get(0)
        })
        .expect("read recovered WAL row");
      assert_eq!(title, "From WAL");
    }
    other => panic!(
      "expected InspectOpen::Ready, got {:?}",
      std::mem::discriminant(&other)
    ),
  }

  assert_eq!(sha256_file(&db_path), main_before, "main DB untouched");
  assert_eq!(sha256_file(&wal_path), wal_before, "WAL file untouched");
}

/// A04: offline control-ledger inspection must enforce the original WAL-mode
/// validation contract without mutating the file.
#[test]
fn offline_control_ledger_enforces_wal_mode_contract() {
  let temp = common::TempDir::new();
  let wal_dir = temp.join("wal-ledger");
  std::fs::create_dir_all(&wal_dir).expect("mkdir wal_dir");
  {
    let _ledger = ControlLedger::init_new(&wal_dir).expect("init real WAL ledger");
  }
  assert!(
    matches!(
      inspect_control_ledger_offline(&wal_dir),
      ControlLedgerRead::Ready(_)
    ),
    "valid WAL control ledger must be Ready via offline inspection"
  );

  // A DELETE-mode SQLite file placed at `restore-control.sqlite` must be
  // rejected as Uninitialized (matching `open_control_connection()`).
  let delete_dir = temp.join("delete-ledger");
  std::fs::create_dir_all(&delete_dir).expect("mkdir delete_dir");
  let delete_path = delete_dir.join(CONTROL_LEDGER_FILENAME);
  {
    let conn = Connection::open(&delete_path).expect("open delete-mode sqlite");
    conn
      .execute_batch(
        "PRAGMA journal_mode = DELETE;\n\
         CREATE TABLE dummy (id INTEGER PRIMARY KEY);",
      )
      .expect("seed delete-mode sqlite");
  }
  let before_hash = sha256_file(&delete_path);
  let read = inspect_control_ledger_offline(&delete_dir);
  assert!(
    matches!(read, ControlLedgerRead::Uninitialized(_)),
    "non-WAL control ledger must classify as Uninitialized, got {read:?}"
  );
  assert_eq!(
    sha256_file(&delete_path),
    before_hash,
    "offline ledger inspection must not mutate non-WAL ledger file"
  );
}

/// A05: unresolved restore artifacts on disk (even with no control ledger)
/// must suppress live-DB port probing and fall back to default port.
#[test]
fn unresolved_restore_artifact_skips_live_db_port_probe_without_ledger() {
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);
  seed_baseline_db(&paths.database_path);
  {
    let conn = Connection::open(&paths.database_path).expect("open baseline");
    conn
      .execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('server.port', '9456')",
        [],
      )
      .expect("set custom port");
    let _: (i64, i64, i64) = conn
      .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
      })
      .expect("checkpoint");
  }
  let _ = std::fs::remove_file(format!("{}-wal", paths.database_path.display()));
  let _ = std::fs::remove_file(format!("{}-shm", paths.database_path.display()));

  // Without unresolved artifacts, `probe_port` reads 9456.
  assert_eq!(probe_port(&paths.data_dir, None), 9456);

  // Drop a `rtwiki.sqlite.restore-partial` artifact with NO control ledger.
  let partial = paths.data_dir.join(RESTORE_PARTIAL_FILENAME);
  std::fs::write(&partial, b"partial").expect("write partial artifact");
  assert_eq!(
    probe_port(&paths.data_dir, None),
    8080,
    "unresolved restore artifact must suppress live-DB port probing"
  );
}

/// B02 / A06: when `rtwiki.sqlite` is locked by another writer, DB-based port
/// resolution must fail closed with `BackendError::Database` (no unsafe
/// read-only SQLite fallback). Known-port `/health` discovery remains intact
/// for callers that already know the target port.
#[tokio::test]
async fn locked_db_port_probe_fails_closed_while_known_port_health_detects_instance() {
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);
  seed_baseline_db(&paths.database_path);
  let configured_port = free_loopback_port();
  assert_ne!(configured_port, 8080);

  {
    let conn = Connection::open(&paths.database_path).expect("open baseline");
    conn
      .execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('server.port', ?1)",
        rusqlite::params![configured_port.to_string()],
      )
      .expect("set non-default port");
    let _: (i64, i64, i64) = conn
      .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
      })
      .expect("checkpoint");
  }
  let _ = std::fs::remove_file(format!("{}-wal", paths.database_path.display()));
  let _ = std::fs::remove_file(format!("{}-shm", paths.database_path.display()));

  // Start Instance 1 on the configured non-default port (it now owns `rtwiki.sqlite`).
  let first = match start_backend(&paths, test_options(8080, true))
    .await
    .expect("start instance 1")
  {
    BackendStart::Running(b) => b,
    BackendStart::ExistingInstance { url } => panic!("unexpected existing instance {url}"),
  };
  assert_eq!(first.current_port(), configured_port);

  // Capture DB and sidecar state AFTER Instance 1 starts (immediately before
  // the refused second startup attempt) so legitimate Instance 1 init writes
  // are excluded from the non-mutation assertion (C01).
  let sidecar_paths = [
    paths.database_path.clone(),
    Path::new(&format!("{}-wal", paths.database_path.display())).to_path_buf(),
    Path::new(&format!("{}-shm", paths.database_path.display())).to_path_buf(),
    Path::new(&format!("{}-journal", paths.database_path.display())).to_path_buf(),
  ];
  let snapshot_state = || -> Vec<(String, Option<String>)> {
    sidecar_paths
      .iter()
      .map(|p| {
        let hash = p.exists().then(|| sha256_file(p));
        (p.display().to_string(), hash)
      })
      .collect()
  };
  let state_before = snapshot_state();

  // 1. DB-based port resolution (`resolve_port_from_db = true`) must fail closed.
  let locked_err = match start_backend(&paths, test_options(8080, true)).await {
    Ok(_) => panic!("locked DB port probe must fail closed instead of opening SQLite again"),
    Err(failure) => failure,
  };
  assert!(
    matches!(locked_err.error, BackendError::Database(_)),
    "expected BackendError::Database on locked DB, got {:?}",
    locked_err.error
  );
  assert_eq!(
    snapshot_state(),
    state_before,
    "failed port probe must not mutate the locked database or any sidecar (-wal/-shm/-journal)"
  );

  // 2. Known-port `/health` discovery (`resolve_port_from_db = false`) still works.
  let detected = start_backend(&paths, test_options(configured_port, false))
    .await
    .expect("known-port /health probe must still detect running instance 1");
  match detected {
    BackendStart::ExistingInstance { url } => {
      assert!(
        url.ends_with(&format!(":{configured_port}/")),
        "expected detected URL on port {configured_port}, got {url}"
      );
    }
    BackendStart::Running(_) => {
      panic!("known-port probe must not start a second server when instance 1 is running");
    }
  }

  let outcome = first.shutdown(Lifecycle::default_shutdown_deadline()).await;
  assert!(matches!(outcome, ShutdownWait::Finished(_)), "{outcome:?}");
}

/// A10 / G8: verify actual end-to-end `start_backend()` main-DB copy counts
/// (0 copies for quiescent startup on Windows, 1 copy for hot-WAL startup).
#[tokio::test]
async fn end_to_end_startup_copy_counts_match_g8_budget() {
  let _copy_guard = copy_count_gate().write().await;
  let temp = common::TempDir::new();

  // 1. Quiescent startup -> 0 copies end-to-end.
  let paths_q = make_paths(&temp);
  seed_baseline_db(&paths_q.database_path);
  let before_q = main_db_copy_count();
  let running_q = match start_backend(&paths_q, test_options(0, true))
    .await
    .expect("quiescent startup")
  {
    BackendStart::Running(b) => b,
    BackendStart::ExistingInstance { url } => panic!("unexpected {url}"),
  };
  let copies_q = main_db_copy_count() - before_q;
  let _ = running_q
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  #[cfg(windows)]
  assert_eq!(
    copies_q, 0,
    "quiescent Windows start_backend() must perform 0 main-DB copies"
  );

  // 2. Hot-WAL startup -> exactly 1 copy end-to-end across port probe +
  //    reconcile + admission + worker handoff.
  let temp_hot = common::TempDir::new();
  let paths_hot = make_paths(&temp_hot);
  seed_baseline_db(&paths_hot.database_path);
  let hot_port = free_loopback_port();
  let scratch = temp_hot.join("scratch-g8.sqlite");
  std::fs::copy(&paths_hot.database_path, &scratch).expect("copy scratch");
  {
    let conn = Connection::open(&scratch).expect("open scratch");
    conn
      .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
      .expect("wal");
    conn
      .execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('server.port', ?1)",
        rusqlite::params![hot_port.to_string()],
      )
      .expect("write port to WAL");
    std::fs::copy(&scratch, &paths_hot.database_path).expect("copy main");
    std::fs::copy(
      format!("{}-wal", scratch.display()),
      format!("{}-wal", paths_hot.database_path.display()),
    )
    .expect("copy wal");
  }
  let before_hot = main_db_copy_count();
  let running_hot = match start_backend(&paths_hot, test_options(8080, true))
    .await
    .expect("hot-WAL startup")
  {
    BackendStart::Running(b) => b,
    BackendStart::ExistingInstance { url } => panic!("unexpected {url}"),
  };
  let copies_hot = main_db_copy_count() - before_hot;
  assert_eq!(running_hot.current_port(), hot_port);
  let _ = running_hot
    .shutdown(Lifecycle::default_shutdown_deadline())
    .await;
  assert_eq!(
    copies_hot, 1,
    "hot-WAL start_backend() must perform at most 1 main-DB copy total"
  );
}

/// G2: legacy database refusal with an existing control ledger AND hot `-wal`
/// sidecar leaves the legacy DB, its `-wal` sidecar, and the existing control
/// ledger completely unchanged.
#[tokio::test]
async fn legacy_refusal_preserves_existing_ledger_and_hot_wal_sidecar() {
  let _copy_guard = copy_count_gate().read().await;
  let temp = common::TempDir::new();
  let paths = make_paths(&temp);

  // Create a quiescent existing control ledger (no unresolved operations).
  let ledger_path = paths.data_dir.join(CONTROL_LEDGER_FILENAME);
  {
    let _ledger = ControlLedger::init_new(&paths.data_dir).expect("init ledger");
  }
  let _ = std::fs::remove_file(format!("{}-wal", ledger_path.display()));
  let _ = std::fs::remove_file(format!("{}-shm", ledger_path.display()));

  // Create a legacy DB with an active uncheckpointed `-wal` sidecar.
  let scratch = temp.join("legacy-scratch.sqlite");
  {
    let conn = Connection::open(&scratch).expect("create legacy scratch");
    conn
      .execute_batch(
        "PRAGMA journal_mode = WAL;\n\
         PRAGMA wal_autocheckpoint = 0;\n\
         CREATE TABLE _migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);\n\
         INSERT INTO _migrations (name) VALUES ('001_create_pages');",
      )
      .expect("seed legacy wal");
    std::fs::copy(&scratch, &paths.database_path).expect("copy legacy main");
    std::fs::copy(
      format!("{}-wal", scratch.display()),
      format!("{}-wal", paths.database_path.display()),
    )
    .expect("copy legacy wal");
  }

  let wal_path = Path::new(&format!("{}-wal", paths.database_path.display())).to_path_buf();
  let db_before = sha256_file(&paths.database_path);
  let wal_before = sha256_file(&wal_path);
  let ledger_before = sha256_file(&ledger_path);

  let failure = match start_backend(&paths, test_options(0, true)).await {
    Ok(_) => panic!("legacy DB with hot WAL must be refused"),
    Err(f) => f,
  };
  assert!(
    matches!(failure.error, BackendError::Database(_)),
    "expected BackendError::Database, got {:?}",
    failure.error
  );
  assert_eq!(
    sha256_file(&paths.database_path),
    db_before,
    "legacy DB unchanged"
  );
  assert_eq!(sha256_file(&wal_path), wal_before, "legacy -wal unchanged");
  assert_eq!(
    sha256_file(&ledger_path),
    ledger_before,
    "existing ledger unchanged"
  );
  assert!(
    !Path::new(&format!("{}-shm", paths.database_path.display())).exists(),
    "no -shm created next to legacy DB"
  );
}
