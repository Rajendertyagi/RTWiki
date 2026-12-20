use super::*;
use std::sync::mpsc;
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Caller cancellation
//
// The restore runs on its own task, so aborting the caller future -- what
// dropping a disconnected HTTP handler does -- must neither stop the restore
// nor skip the shutdown request on success. Every abort is placed with a
// gate (a held restore gate, a channel inside the file operations, a channel
// inside the logger), never with a sleep.
// ---------------------------------------------------------------------------

/// Waits (bounded) for the detached restore to request shutdown. That is the
/// success signal: only `RestoreOutcome::Ok` cancels the token.
async fn wait_for_shutdown(token: &CancellationToken) {
  timeout(TIMEOUT, token.cancelled())
    .await
    .expect("the detached restore must request shutdown even when its caller is gone");
}

/// Waits (bounded) for the detached restore to reopen the database after a
/// rolled-back failure, yielding to the runtime between checks (no sleep).
async fn wait_for_reopen(worker: &DbWorker) {
  let deadline = std::time::Instant::now() + TIMEOUT;
  while worker.is_shutdown() {
    assert!(
      std::time::Instant::now() < deadline,
      "the detached restore never reopened the database"
    );
    tokio::task::yield_now().await;
  }
}

/// The pre-restore files kept in `dir` (the previous database and sidecars).
fn pre_restore_files(dir: &Path) -> Vec<PathBuf> {
  std::fs::read_dir(dir)
    .expect("data dir")
    .filter_map(|entry| entry.ok())
    .map(|entry| entry.path())
    .filter(|path| {
      path
        .file_name()
        .map(|name| name.to_string_lossy().starts_with("rtwiki.pre-restore-"))
        .unwrap_or(false)
    })
    .collect()
}

/// The pre-restore copies of the main database file (not its sidecars).
fn pre_restore_main_db(dir: &Path) -> Vec<PathBuf> {
  pre_restore_files(dir)
    .into_iter()
    .filter(|path| path.to_string_lossy().ends_with("rtwiki.sqlite"))
    .collect()
}

/// Copy outcome for [`GatedOps`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyOutcome {
  Success,
  Failure,
}

/// Filesystem operations that hold the restore inside `copy` until the test
/// releases them. The sidecars are reported present (like `RecordingOps`) so
/// the whole move-aside sequence has happened by the time the copy gate
/// opens, and the copy is a real filesystem copy, so it runs on the blocking
/// pool and its gate never blocks a Tokio worker.
struct GatedOps {
  inner: RealRestoreFileOps,
  renamed: Mutex<Vec<(PathBuf, PathBuf)>>,
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<mpsc::Receiver<()>>,
  /// Write half the backup at the destination before opening the gate: the
  /// abort then lands in the middle of a copy, not before it.
  partial_before_gate: bool,
  outcome: CopyOutcome,
}

impl GatedOps {
  fn new(
    partial_before_gate: bool,
    outcome: CopyOutcome,
  ) -> (
    Arc<Self>,
    tokio::sync::oneshot::Receiver<()>,
    mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
      Arc::new(Self {
        inner: RealRestoreFileOps,
        renamed: Mutex::new(Vec::new()),
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
        partial_before_gate,
        outcome,
      }),
      entered_rx,
      release_tx,
    )
  }

  fn is_sidecar(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with("-wal") || text.ends_with("-shm")
  }
}

impl RestoreFileOps for GatedOps {
  fn exists(&self, path: &Path) -> bool {
    if Self::is_sidecar(path) {
      return true;
    }
    self.inner.exists(path)
  }

  fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
    self
      .renamed
      .lock()
      .expect("rename lock")
      .push((from.to_path_buf(), to.to_path_buf()));
    if Self::is_sidecar(from) {
      // The source is faked as present, so the rename must really move it:
      // the rollback renames the preserved sidecars back and the test checks
      // nothing is left behind.
      let _ = std::fs::remove_file(from);
      std::fs::write(to, b"sidecar")?;
      return Ok(());
    }
    self.inner.rename(from, to)
  }

  fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
    if self.partial_before_gate {
      let bytes = std::fs::read(from)?;
      std::fs::write(to, &bytes[..bytes.len() / 2])?;
    }
    if let Some(entered) = self.entered.lock().expect("entered lock").take() {
      let _ = entered.send(());
      let _ = self.release.lock().expect("release lock").recv();
    }
    match self.outcome {
      CopyOutcome::Success => self.inner.copy(from, to),
      CopyOutcome::Failure => Err(io::Error::other("ENOSPC: no space left on device")),
    }
  }

  fn remove_file(&self, path: &Path) -> io::Result<()> {
    self.inner.remove_file(path)
  }

  fn copy_is_blocking(&self) -> bool {
    true
  }
}

/// Logger that holds the restore at the `restore_written` line -- after the
/// copy succeeded, before the outcome is sent -- until the test releases it.
struct PostCopyGateLogger {
  entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
  release: Mutex<mpsc::Receiver<()>>,
}

impl PostCopyGateLogger {
  fn new() -> (
    Arc<Self>,
    tokio::sync::oneshot::Receiver<()>,
    mpsc::Sender<()>,
  ) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    (
      Arc::new(Self {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(release_rx),
      }),
      entered_rx,
      release_tx,
    )
  }
}

impl Logger for PostCopyGateLogger {
  fn info(&self, _message: &str, context: LogContext<'_>) {
    let restore_written = context
      .iter()
      .any(|(key, value)| *key == "event" && *value == json!("restore_written"));
    if !restore_written {
      return;
    }
    if let Some(entered) = self.entered.lock().expect("entered lock").take() {
      let _ = entered.send(());
      let _ = self.release.lock().expect("release lock").recv();
    }
  }
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, _message: &str, _context: LogContext<'_>) {}
}

/// The stage before the database is closed: the restore is parked on the
/// held restore gate (its very first await), the caller is aborted, and the
/// restore still completes and requests shutdown once the gate is released.
#[tokio::test]
async fn an_aborted_caller_before_the_close_leaves_the_restore_running() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let held = restore_gate().acquire().await.expect("held restore gate");
  let receiver = spawn_restore(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
  );
  let caller = tokio::spawn(async move { receiver.wait().await });
  // One yield runs the spawned restore up to its first await, the held gate.
  tokio::task::yield_now().await;
  assert!(!fx.worker.is_shutdown(), "the restore cannot pass the gate");

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  drop(held);

  wait_for_shutdown(&shutdown).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(pre_restore_main_db(&fx.data_dir()).len(), 1);
}

/// The stage after the database is closed and the original files were moved
/// aside: the copy gate opens only after all three renames.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_after_the_move_leaves_the_restore_running() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let (ops, entered, release) = GatedOps::new(false, CopyOutcome::Success);
  let receiver = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    ops.clone(),
    DEADLINE,
  );
  let caller = tokio::spawn(async move { receiver.wait().await });
  entered.await.expect("the restore reached the copy");

  // The database is closed and every original file (main, -wal, -shm) has
  // been moved under the pre-restore name.
  assert!(fx.worker.is_shutdown());
  assert_eq!(ops.renamed.lock().expect("renames").len(), 3);
  assert_eq!(pre_restore_files(&fx.data_dir()).len(), 3);
  assert_eq!(pre_restore_main_db(&fx.data_dir()).len(), 1);
  assert!(
    !shutdown.is_cancelled(),
    "shutdown is requested only once the restore succeeds"
  );

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release the copy");

  wait_for_shutdown(&shutdown).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// The stage in the middle of the copy: half the backup is already at the
/// live path when the caller is aborted; the detached restore finishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_during_the_copy_leaves_the_restore_running() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  let backup = take_backup(&fx).await;
  let backup_bytes = std::fs::read(&backup).expect("backup bytes");
  let shutdown = CancellationToken::new();

  let (ops, entered, release) = GatedOps::new(true, CopyOutcome::Success);
  let receiver = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  );
  let caller = tokio::spawn(async move { receiver.wait().await });
  entered.await.expect("the restore reached the copy");

  // A copy really is in progress: the destination holds exactly the first
  // half of the backup.
  assert_eq!(
    std::fs::read(fx.database_path()).expect("partial copy"),
    backup_bytes[..backup_bytes.len() / 2]
  );

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release the copy");

  wait_for_shutdown(&shutdown).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
}

/// A copy failure with the caller already aborted still rolls back and
/// reopens the database: the detached restore owns the recovery, so a
/// disconnected client cannot leave the server on a closed database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_during_a_failing_copy_still_rolls_back_and_reopens() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Before").await;
  let backup = take_backup(&fx).await;
  insert_page(&fx.worker, "p2", "After").await;
  let shutdown = CancellationToken::new();

  let (ops, entered, release) = GatedOps::new(true, CopyOutcome::Failure);
  let receiver = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    shutdown.clone(),
    chrono::Utc::now(),
    ops,
    DEADLINE,
  );
  let caller = tokio::spawn(async move { receiver.wait().await });
  entered.await.expect("the restore reached the copy");
  assert!(fx.worker.is_shutdown(), "closed before the copy");
  assert_eq!(pre_restore_main_db(&fx.data_dir()).len(), 1);

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release the failing copy");

  wait_for_reopen(&fx.worker).await;
  // The previous wiki is back in place (the pre-restore copy was renamed
  // back, not left behind) and it serves through the same handle.
  assert_eq!(page_titles(&fx.database_path()), ["After", "Before"]);
  assert!(pre_restore_files(&fx.data_dir()).is_empty());
  fx.worker
    .submit(|conn| {
      conn.query_row("SELECT count(*) FROM pages", [], |row| row.get::<_, i64>(0))?;
      Ok(())
    })
    .await
    .expect("the worker serves after the rollback");
  // A failed restore never requests shutdown, aborted caller or not.
  assert!(!shutdown.is_cancelled());
  // The backup was not consumed.
  assert!(backup.exists());
}

/// The stage after the copy completed: the caller is aborted at the
/// `restore_written` log line, before the outcome is sent, and the shutdown
/// request still happens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_caller_after_the_copy_still_requests_shutdown() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;
  let shutdown = CancellationToken::new();

  let (logger, entered, release) = PostCopyGateLogger::new();
  let receiver = spawn_restore_with(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    logger,
    shutdown.clone(),
    chrono::Utc::now(),
    Arc::new(RealRestoreFileOps),
    DEADLINE,
  );
  let caller = tokio::spawn(async move { receiver.wait().await });
  entered.await.expect("the restore copied the backup");

  caller.abort();
  assert!(caller
    .await
    .expect_err("the caller was aborted")
    .is_cancelled());
  release.send(()).expect("release the logger");

  // The receiver is gone: the send fails, and the cancellation still runs.
  wait_for_shutdown(&shutdown).await;
  assert!(fx.worker.is_shutdown(), "left closed for the shutdown");
  assert_eq!(page_titles(&fx.database_path()), ["Kept"]);
  assert_eq!(pre_restore_main_db(&fx.data_dir()).len(), 1);
}

/// P1.4: the supervisor owns the restore's admission permit until the terminal
/// outcome is recorded, so a shutdown barrier cannot pass before settlement.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_barrier_waits_for_the_supervised_settlement() {
  let _guard = test_guard().await;
  let fx = make_fixture();
  insert_page(&fx.worker, "p1", "Kept").await;
  take_backup(&fx).await;

  let (ops, entered, release) = GatedOps::new(false, CopyOutcome::Success);
  // Registered like the route registers it, so the durable-history step is
  // the production one.
  let operation = begin_restore_operation(fx.data_dir(), Some(uuid::Uuid::new_v4().to_string()))
    .await
    .expect("the restore slot is free");
  spawn_restore_for_operation(
    fx.worker.clone(),
    fx.data_dir(),
    "rtwiki-backup-daily".to_string(),
    shared_logger(&fx.logger),
    CancellationToken::new(),
    chrono::Utc::now(),
    ops,
    DEADLINE,
    Arc::clone(&operation),
  );
  entered.await.expect("the restore reached the copy");

  // A shutdown started now must wait: the supervisor still holds the permit.
  let barrier =
    tokio::spawn(async move { restore_gate().begin_shutdown(Duration::from_secs(10)).await });
  tokio::time::sleep(Duration::from_millis(50)).await;
  assert!(
    !barrier.is_finished(),
    "the barrier waits for the supervisor"
  );
  assert!(operation.settlement().is_none(), "nothing settled yet");

  release.send(()).expect("release the copy");
  let barrier = barrier
    .await
    .expect("barrier task")
    .expect("the barrier follows settlement");
  assert!(
    operation.settlement().is_some(),
    "the outcome is recorded before the permit is released"
  );
  // Durable completion is part of the same barrier: by the time it passes,
  // the completed id is on disk and the settled journal is gone, so a
  // shutdown can never discard the authoritative record first.
  let history = std::fs::read_to_string(rtwiki_lib::features::backup::restore_operations_path(
    &fx.data_dir(),
  ))
  .expect("the completed id is durable");
  assert!(history.contains(operation.id()), "{history}");
  assert!(
    !rtwiki_lib::features::backup::restore_journal_path(&fx.data_dir()).exists(),
    "the journal is only discarded after the durable record"
  );
  // The supervisor handle is retained, so a quit path can bounded-join it
  // before the runtime is dropped instead of unwinding it mid-settlement.
  assert!(
    rtwiki_lib::features::backup::join_restore_supervisor(Duration::from_secs(5)).await,
    "the supervisor is joinable and finishes"
  );
  // Leave admission open for the rest of this binary's tests.
  drop(barrier);
  assert_eq!(restore_gate().admission(), RestoreAdmission::Running);
}
