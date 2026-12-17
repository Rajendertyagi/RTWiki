use std::path::Path;

/// Name of the temporary file a restore copy writes beside the live database
/// before renaming it into place. A crash mid-copy leaves this file (never a
/// truncated live database), and startup refuses to silently create an empty
/// wiki when it finds one with no live database.
pub const RESTORE_PARTIAL_FILENAME: &str = "rtwiki.restore-partial";

/// The filesystem operations a restore performs. The real implementation is
/// [`RealRestoreFileOps`]; the trait is the Rust counterpart of the
/// `mock.module('node:fs', ...)` seam Bun's rollback tests use
/// (`tests/backup-restore-rollback.test.ts:104-107`), so a copy failure can
/// be forced deterministically without a test-only branch in production
/// code.
pub trait RestoreFileOps: Send + Sync {
  fn exists(&self, path: &Path) -> bool;
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64>;
  fn remove_file(&self, path: &Path) -> std::io::Result<()>;

  /// Whether [`Self::copy`] is a full filesystem copy that can block for
  /// minutes on a multi-GB database. The production implementation is, so the
  /// restore runs it on a blocking thread; the in-memory test doubles are
  /// not, so their recorded calls stay on the test task.
  fn copy_is_blocking(&self) -> bool {
    false
  }
}

/// The production filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealRestoreFileOps;

/// Copies `from` to `to` durably: the bytes go to
/// [`RESTORE_PARTIAL_FILENAME`] beside the destination, are flushed with
/// `sync_all`, and only a complete, flushed file is renamed onto the
/// destination.
///
/// A plain copy straight onto the live path is not crash-safe: a crash
/// mid-copy leaves a truncated live database, and a crash after the sidecars
/// were renamed away leaves no live database at all -- the next start would
/// then migrate an empty file and report a clean, empty wiki. With this
/// ordering the live path is either the previous database or the complete new
/// one; a crash leaves the partial file behind for startup to report.
pub fn durable_copy(from: &Path, to: &Path) -> std::io::Result<u64> {
  let partial = to.with_file_name(RESTORE_PARTIAL_FILENAME);
  let result = (|| {
    let mut source = std::fs::File::open(from)?;
    let mut destination = std::fs::File::create(&partial)?;
    let copied = std::io::copy(&mut source, &mut destination)?;
    destination.sync_all()?;
    drop(destination);
    std::fs::rename(&partial, to)?;
    Ok(copied)
  })();
  if result.is_err() {
    // Best effort: the caller rolls back to the previous database, and a
    // stale partial would otherwise refuse the next start.
    let _ = std::fs::remove_file(&partial);
  }
  result
}

impl RestoreFileOps for RealRestoreFileOps {
  fn exists(&self, path: &Path) -> bool {
    path.exists()
  }
  fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
  }
  fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
    durable_copy(from, to)
  }
  fn remove_file(&self, path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
      Ok(()) => Ok(()),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(err) => Err(err),
    }
  }
  fn copy_is_blocking(&self) -> bool {
    true
  }
}
