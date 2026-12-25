use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackupStageHook {
  Vacuum,
  QuickCheck,
  Rename,
  PartialCleanup,
}

struct StageBarrier {
  stage: BackupStageHook,
  data_dir: PathBuf,
  reached: tokio::sync::oneshot::Sender<()>,
  release: std::sync::mpsc::Receiver<()>,
}

static STAGE_BARRIER: std::sync::OnceLock<std::sync::Mutex<Option<StageBarrier>>> =
  std::sync::OnceLock::new();

pub(super) fn install_stage_barrier(
  stage: BackupStageHook,
  data_dir: PathBuf,
) -> (
  tokio::sync::oneshot::Receiver<()>,
  std::sync::mpsc::Sender<()>,
) {
  let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
  let (release_tx, release_rx) = std::sync::mpsc::channel();
  let slot = STAGE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  *slot.lock().expect("stage barrier lock") = Some(StageBarrier {
    stage,
    data_dir,
    reached: reached_tx,
    release: release_rx,
  });
  (reached_rx, release_tx)
}

pub(super) fn maybe_pause_at_stage(stage: BackupStageHook, path: &Path) {
  let slot = STAGE_BARRIER.get_or_init(|| std::sync::Mutex::new(None));
  let barrier = {
    let mut guard = slot.lock().expect("stage barrier lock");
    if guard
      .as_ref()
      .is_some_and(|b| b.stage == stage && path.starts_with(&b.data_dir))
    {
      guard.take()
    } else {
      None
    }
  };
  if let Some(barrier) = barrier {
    let _ = barrier.reached.send(());
    let _ = barrier.release.recv();
  }
}
