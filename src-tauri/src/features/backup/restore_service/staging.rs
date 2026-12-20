//! The private staging copy of the selected backup.
//!
//! A restore must validate exactly the bytes it later writes to the live
//! path. The selected slot can be replaced by a backup job between validation
//! and the copy, and an outside writer can replace it at any time. Copying the
//! slot once into a private staging name and validating that copy makes the
//! artifact immutable for the rest of the restore: nothing else writes the
//! staging name, and the restore consumes exactly the file it validated.
//!
//! The copy lives in `data/` beside the live database, on the same volume, so
//! the final copy is a local file copy. It is deliberately **not**
//! [`RESTORE_PARTIAL_FILENAME`](super::file_ops::RESTORE_PARTIAL_FILENAME):
//! `durable_copy` owns that name for the last copy onto the live path, and a
//! crash in either stage must be distinguishable at startup
//! ([`super::leftovers::assess_restore_leftovers`]).
//!
//! The copy is hashed while it is written, in one pass, so the recorded
//! SHA-256 is the digest of exactly the staged bytes -- the artifact that is
//! validated afterwards.

use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Name of the private staging copy inside `data/`.
pub const RESTORE_STAGING_FILENAME: &str = "rtwiki.restore-candidate";

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`: a symlink, junction or other
/// reparse point. Checked through metadata, not `is_symlink`, because an NTFS
/// junction is a directory reparse point that `is_symlink` does not report.
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Chunk size of the copy-and-hash pass.
const STAGING_CHUNK_BYTES: usize = 1024 * 1024;

/// Why a backup could not be staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageFailure {
  /// The selected backup resolves outside `data/backups`, or a reparse point
  /// redirects it there.
  PathOutside,
  /// The selected backup does not exist, or is not a file.
  Missing,
  /// The staging copy could not be written safely.
  Io(String),
}

/// The private copy a restore validates and then consumes.
///
/// Dropping it removes the staging file (best effort). Every normal exit --
/// success, refusal, rollback -- therefore leaves no staging file behind; a
/// hard crash leaves one for the startup assessment, which reports it rather
/// than letting the next start migrate it silently.
#[derive(Debug)]
pub struct StagedCandidate {
  path: PathBuf,
  byte_size: u64,
  sha256: String,
}

impl StagedCandidate {
  pub fn path(&self) -> &Path {
    &self.path
  }

  pub fn byte_size(&self) -> u64 {
    self.byte_size
  }

  /// Lowercase hex SHA-256 of the staged bytes.
  pub fn sha256(&self) -> &str {
    &self.sha256
  }
}

impl Drop for StagedCandidate {
  fn drop(&mut self) {
    let _ = std::fs::remove_file(&self.path);
  }
}

/// Copies `source` (a slot inside `data/backups/`) to the private staging name
/// in `data_dir`, hashing the bytes as they are written.
///
/// Blocking filesystem work: the restore runs it on a blocking thread.
pub fn stage_backup(data_dir: &Path, source: &Path) -> Result<StagedCandidate, StageFailure> {
  let backups = super::super::backup_service::backups_dir_for(data_dir);
  ensure_contained(&backups, source)?;

  let metadata = std::fs::metadata(source).map_err(classify_path_error)?;
  if !metadata.is_file() {
    return Err(StageFailure::Missing);
  }

  let staging = data_dir.join(RESTORE_STAGING_FILENAME);
  prepare_staging_target(&staging)?;

  let copied = match copy_and_hash(source, &staging) {
    Ok(copied) => copied,
    Err(error) => {
      let _ = std::fs::remove_file(&staging);
      return Err(StageFailure::Io(error.to_string()));
    }
  };
  let (byte_size, sha256) = copied;
  if byte_size != metadata.len() {
    // The slot changed while it was copied. RTWiki's own writer is excluded
    // by the backup lease, so this is an outside writer: the staged bytes are
    // a mix of two files and cannot be trusted even if they happened to
    // validate.
    let _ = std::fs::remove_file(&staging);
    return Err(StageFailure::Io(format!(
      "the backup changed while it was staged ({byte_size} of {} bytes)",
      metadata.len()
    )));
  }

  Ok(StagedCandidate {
    path: staging,
    byte_size,
    sha256,
  })
}

/// Refuses a candidate that leaves `backups_dir`, lexically or through a
/// reparse point.
///
/// The bare-filename rule already makes a lexical escape impossible; this is
/// the authority at the filesystem boundary, where `backups` itself could be
/// a junction to somewhere else. A reparse point on the candidate or its
/// parent is refused outright -- even one that canonicalises back inside --
/// because the redirect is the thing being rejected, not just its current
/// target.
fn ensure_contained(backups_dir: &Path, source: &Path) -> Result<(), StageFailure> {
  if is_reparse_point(source) || is_reparse_point(backups_dir) {
    return Err(StageFailure::PathOutside);
  }
  let canonical_dir = backups_dir.canonicalize().map_err(classify_path_error)?;
  let canonical_source = source.canonicalize().map_err(classify_path_error)?;
  if canonical_source == canonical_dir || !canonical_source.starts_with(&canonical_dir) {
    return Err(StageFailure::PathOutside);
  }
  Ok(())
}

fn classify_path_error(error: std::io::Error) -> StageFailure {
  match error.kind() {
    std::io::ErrorKind::NotFound => StageFailure::Missing,
    _ => StageFailure::Io(error.to_string()),
  }
}

/// Makes the staging name safe to create: an existing plain file is removed
/// (a stale copy from a crashed restore), while a reparse point or directory
/// is refused instead of written through.
fn prepare_staging_target(staging: &Path) -> Result<(), StageFailure> {
  match std::fs::symlink_metadata(staging) {
    Ok(metadata) => {
      if is_reparse_metadata(&metadata) {
        return Err(StageFailure::Io(
          "the restore staging path is a reparse point; refusing to write through it".to_string(),
        ));
      }
      if metadata.is_dir() {
        return Err(StageFailure::Io(
          "the restore staging path is a directory".to_string(),
        ));
      }
      std::fs::remove_file(staging).map_err(|error| StageFailure::Io(error.to_string()))?;
    }
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
    Err(error) => return Err(StageFailure::Io(error.to_string())),
  }
  Ok(())
}

/// One read pass: the bytes written are the bytes hashed, so the digest
/// describes the staged file exactly.
fn copy_and_hash(source: &Path, staging: &Path) -> std::io::Result<(u64, String)> {
  let mut source = File::open(source)?;
  // `create_new` never follows an existing name: if anything appears at the
  // staging path after the check above, this fails instead of writing through
  // it.
  let mut destination = OpenOptions::new()
    .write(true)
    .create_new(true)
    .open(staging)?;
  let mut hasher = Sha256::new();
  let mut buffer = vec![0u8; STAGING_CHUNK_BYTES];
  let mut total: u64 = 0;
  loop {
    let read = source.read(&mut buffer)?;
    if read == 0 {
      break;
    }
    hasher.update(&buffer[..read]);
    destination.write_all(&buffer[..read])?;
    total += read as u64;
  }
  destination.sync_all()?;
  let digest = hasher.finalize();
  Ok((total, hex_digest(&digest[..])))
}

fn hex_digest(digest: &[u8]) -> String {
  use std::fmt::Write as _;
  let mut text = String::with_capacity(digest.len() * 2);
  for byte in digest {
    let _ = write!(text, "{byte:02x}");
  }
  text
}

fn is_reparse_point(path: &Path) -> bool {
  std::fs::symlink_metadata(path)
    .map(|metadata| is_reparse_metadata(&metadata))
    .unwrap_or(false)
}

fn is_reparse_metadata(metadata: &std::fs::Metadata) -> bool {
  #[cfg(windows)]
  {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
  }
  #[cfg(not(windows))]
  {
    metadata.file_type().is_symlink()
  }
}
