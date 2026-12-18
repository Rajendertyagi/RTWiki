//! Import service layer: the process-local preview store between
//! `POST /api/import/preview` and `POST /api/import/confirm` (port of
//! `src/server/ingest/preview-store.ts`).
//!
//! The store lives on the app instance ([`crate::core::state::AppState`]),
//! never on disk and never in SQLite: a restart discards every pending
//! preview and the client previews again. A preview is consumed on read, so a
//! second confirm cannot duplicate pages. Entries expire after the TTL, the
//! entry count and aggregate bytes are bounded (the oldest are evicted first)
//! and one preview may hold at most the shared file count. Eviction and
//! discard only ever drop an uncommitted preview, never data.

use super::models::PreparedImport;
use crate::core::config::{
  IMPORT_PREVIEW_MAX_ENTRIES, IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW, IMPORT_PREVIEW_MAX_TOTAL_BYTES,
  IMPORT_PREVIEW_TTL_MS,
};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct PreviewEntry {
  prepareds: Vec<PreparedImport>,
  /// Monotonic stamp. A wall clock that jumps (NTP, a manual time change)
  /// cannot stall expiry: unlike the old `SystemTime` stamp, `Instant`
  /// never moves backwards.
  created_at: Instant,
  /// Actual retained bytes: every representation the descriptor keeps
  /// resident (attachment bytes, extracted text, Markdown and page content,
  /// extracted images), not just the uploaded file.
  bytes: usize,
}

/// The real in-memory footprint of one prepared import. `byte_size` describes
/// the primary file to the user, but the descriptor holds the file bytes, the
/// search text, the Markdown, the serialized page content (which embeds the
/// Markdown again) and any images extracted from a document; all of those
/// stay resident until confirm or discard, so all of them are counted.
fn retained_bytes(prepared: &PreparedImport) -> usize {
  prepared.attachment.data.len()
    + prepared
      .attachment
      .extracted_text
      .as_deref()
      .map_or(0, str::len)
    + prepared.markdown.as_deref().map_or(0, str::len)
    + prepared.page.as_ref().map_or(0, |page| page.content.len())
    + prepared
      .images
      .iter()
      .map(|image| image.data.len())
      .sum::<usize>()
}

struct Inner {
  /// Insertion order: the front entry is the oldest.
  entries: VecDeque<(String, PreviewEntry)>,
  total_bytes: usize,
}

/// The bounded, process-local preview store.
pub struct PreviewStore {
  inner: Mutex<Inner>,
  ttl: Duration,
  max_entries: usize,
  max_total_bytes: usize,
  max_files_per_preview: usize,
}

impl PreviewStore {
  pub fn new() -> Self {
    Self::with_limits(
      Duration::from_millis(IMPORT_PREVIEW_TTL_MS),
      IMPORT_PREVIEW_MAX_ENTRIES,
      IMPORT_PREVIEW_MAX_TOTAL_BYTES,
      IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW,
    )
  }

  /// Explicit bounds (the Bun factory's parameters; tests use small values).
  pub fn with_limits(
    ttl: Duration,
    max_entries: usize,
    max_total_bytes: usize,
    max_files_per_preview: usize,
  ) -> Self {
    PreviewStore {
      inner: Mutex::new(Inner {
        entries: VecDeque::new(),
        total_bytes: 0,
      }),
      ttl,
      max_entries,
      max_total_bytes,
      max_files_per_preview,
    }
  }

  /// How many files one preview may hold (the route refuses earlier).
  pub fn max_files_per_preview(&self) -> usize {
    self.max_files_per_preview
  }

  /// Stores a prepared batch and returns its one-time id, or `None` when
  /// the batch has more files than a single preview may hold.
  pub fn store(&self, prepareds: Vec<PreparedImport>) -> Option<String> {
    let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
    // Lazy expiry: entries are oldest-first, so only the front can be
    // expired and only as far as the TTL reaches.
    self.drop_expired_front(&mut inner);
    if prepareds.len() > self.max_files_per_preview {
      return None;
    }
    let bytes: usize = prepareds.iter().map(retained_bytes).sum();
    // A single preview is admitted even when it alone exceeds the budget:
    // the multipart body limit already bounds one request.
    while !inner.entries.is_empty() && inner.total_bytes + bytes > self.max_total_bytes {
      if let Some((_, removed)) = inner.entries.pop_front() {
        inner.total_bytes -= removed.bytes;
      }
    }
    while !inner.entries.is_empty() && inner.entries.len() >= self.max_entries {
      if let Some((_, removed)) = inner.entries.pop_front() {
        inner.total_bytes -= removed.bytes;
      }
    }
    let id = uuid::Uuid::new_v4().to_string();
    inner.entries.push_back((
      id.clone(),
      PreviewEntry {
        prepareds,
        created_at: Instant::now(),
        bytes,
      },
    ));
    inner.total_bytes += bytes;
    Some(id)
  }

  /// Returns and removes a batch, or `None` when the id is unknown/expired.
  pub fn take(&self, id: &str) -> Option<Vec<PreparedImport>> {
    let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
    let index = inner.entries.iter().position(|(key, _)| key == id)?;
    let (_, entry) = inner.entries.remove(index)?;
    inner.total_bytes -= entry.bytes;
    if self.expired(&entry) {
      // Lazy TTL check: an expired preview is released on the access
      // that would have consumed it, and answered as unknown.
      return None;
    }
    Some(entry.prepareds)
  }

  /// Releases a cancelled preview. Returns true only when an entry was
  /// removed; idempotent otherwise.
  pub fn discard(&self, id: &str) -> bool {
    let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
    let Some(index) = inner.entries.iter().position(|(key, _)| key == id) else {
      return false;
    };
    let Some((_, entry)) = inner.entries.remove(index) else {
      return false;
    };
    inner.total_bytes -= entry.bytes;
    !self.expired(&entry)
  }

  /// Number of live entries (diagnostics and bounds tests). Expired entries
  /// are dropped as they are counted.
  pub fn size(&self) -> usize {
    let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
    inner.entries.retain(|(_, entry)| !self.expired(entry));
    inner.total_bytes = inner.entries.iter().map(|(_, entry)| entry.bytes).sum();
    inner.entries.len()
  }

  fn expired(&self, entry: &PreviewEntry) -> bool {
    entry.created_at.elapsed() > self.ttl
  }

  /// Drops expired entries from the oldest end. Insertion order is age
  /// order, so the first live entry ends the scan.
  fn drop_expired_front(&self, inner: &mut Inner) {
    while inner
      .entries
      .front()
      .is_some_and(|(_, entry)| self.expired(entry))
    {
      if let Some((_, removed)) = inner.entries.pop_front() {
        inner.total_bytes -= removed.bytes;
      }
    }
  }
}

impl Default for PreviewStore {
  fn default() -> Self {
    Self::new()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::features::import::models::{
    IngestWarning, PreparedAttachment, PreparedImage, PreparedPage,
  };
  use crate::features::pages::models::PageType;

  fn fake_prepared(byte_size: usize) -> PreparedImport {
    PreparedImport {
      attachment: PreparedAttachment {
        id: uuid::Uuid::new_v4().to_string(),
        mime_type: "text/markdown".to_string(),
        byte_size: byte_size as i64,
        kind: "document".to_string(),
        extracted_text: None,
        original_name: "x.md".to_string(),
        checksum: "x".to_string(),
        data: vec![0; byte_size].into(),
      },
      page: None,
      attach_to_page: None,
      detected_format: None,
      intent: None,
      markdown: None,
      images: Vec::new(),
      provenance: None,
      warnings: Vec::<IngestWarning>::new(),
      mime_type: "text/markdown".to_string(),
      byte_size: byte_size as i64,
    }
  }

  const LONG_TTL: Duration = Duration::from_secs(10 * 60);

  /// Ages an entry on the monotonic clock exactly as real time passing
  /// would, without sleeping in the test.
  fn backdate(store: &PreviewStore, id: &str, age: Duration) {
    let mut inner = store.inner.lock().unwrap_or_else(|err| err.into_inner());
    let (_, entry) = inner
      .entries
      .iter_mut()
      .find(|(key, _)| key == id)
      .expect("entry exists");
    entry.created_at = Instant::now()
      .checked_sub(age)
      .expect("the monotonic clock represents the age");
  }

  #[test]
  fn evicts_the_oldest_entries_until_the_byte_budget_is_met() {
    let store = PreviewStore::with_limits(LONG_TTL, 10, 100, 10);
    let first = store.store(vec![fake_prepared(60)]).expect("stored");
    let second = store.store(vec![fake_prepared(60)]).expect("stored");
    assert!(store.take(&first).is_none());
    assert!(store.take(&second).is_some());
  }

  #[test]
  fn counts_extracted_image_bytes_toward_the_budget() {
    let store = PreviewStore::with_limits(LONG_TTL, 10, 100, 10);
    let mut with_image = fake_prepared(10);
    with_image.images.push(PreparedImage {
      id: uuid::Uuid::new_v4().to_string(),
      mime_type: "image/png".to_string(),
      byte_size: 80,
      original_name: "i.png".to_string(),
      checksum: "i".to_string(),
      data: vec![0; 80].into(),
    });
    let first = store.store(vec![with_image]).expect("stored");
    let second = store.store(vec![fake_prepared(20)]).expect("stored");
    assert!(store.take(&first).is_none());
    assert!(store.take(&second).is_some());
  }

  #[test]
  fn rejects_a_batch_with_more_files_than_a_preview_may_hold() {
    let store = PreviewStore::with_limits(LONG_TTL, 10, 1000, 2);
    assert!(store
      .store(vec![fake_prepared(1), fake_prepared(1), fake_prepared(1)])
      .is_none());
    assert_eq!(store.size(), 0);
    assert!(store
      .store(vec![fake_prepared(1), fake_prepared(1)])
      .is_some());
    assert_eq!(store.size(), 1);
  }

  #[test]
  fn counts_markdown_and_page_content_toward_the_budget() {
    let store = PreviewStore::with_limits(LONG_TTL, 10, 100, 10);
    let mut first = fake_prepared(10);
    first.markdown = Some("m".repeat(50));
    first.page = Some(PreparedPage {
      id: uuid::Uuid::new_v4().to_string(),
      title: "t".to_string(),
      page_type: PageType::Markdown,
      content: "c".repeat(50),
      parent_id: None,
      icon: None,
      color: None,
    });
    // 10 bytes of attachment + 50 of Markdown + 50 of page content.
    let first_id = store.store(vec![first]).expect("stored");
    let second_id = store.store(vec![fake_prepared(10)]).expect("stored");
    // If only the attachment bytes were counted, both would fit in 100.
    assert!(
      store.take(&first_id).is_none(),
      "the first preview was evicted"
    );
    assert!(store.take(&second_id).is_some());
  }

  #[test]
  fn sweeps_expired_entries_on_take_and_discard() {
    let ttl = Duration::from_millis(50);
    let store = PreviewStore::with_limits(ttl, 10, 1000, 10);
    let a = store.store(vec![fake_prepared(10)]).expect("stored");
    let b = store.store(vec![fake_prepared(10)]).expect("stored");
    assert_eq!(store.size(), 2);
    backdate(&store, &a, ttl + Duration::from_millis(1));
    backdate(&store, &b, ttl + Duration::from_millis(1));
    assert!(store.take(&a).is_none(), "take reports an expired entry");
    assert!(
      !store.discard(&b),
      "discard releases an expired entry but reports no live removal"
    );
    assert_eq!(store.size(), 0);
    assert!(store.take(&b).is_none(), "discard removed it");
  }

  #[test]
  fn an_expired_entry_is_checked_lazily_when_it_is_accessed() {
    let ttl = Duration::from_millis(50);
    let store = PreviewStore::with_limits(ttl, 10, 1000, 10);
    let stale = store.store(vec![fake_prepared(10)]).expect("stored");
    backdate(&store, &stale, ttl + Duration::from_millis(1));
    // A store after the TTL releases the expired front entry, and a fresh
    // entry is then readable: expiry is per entry, on access, not a scan
    // that could drop a live entry.
    let fresh = store.store(vec![fake_prepared(10)]).expect("stored");
    assert!(store.take(&stale).is_none());
    assert!(store.take(&fresh).is_some());
  }

  #[test]
  fn evicts_from_the_oldest_end_in_insertion_order() {
    let store = PreviewStore::with_limits(LONG_TTL, 2, 10_000, 10);
    let first = store.store(vec![fake_prepared(10)]).expect("stored");
    let second = store.store(vec![fake_prepared(10)]).expect("stored");
    let third = store.store(vec![fake_prepared(10)]).expect("stored");
    assert!(store.take(&first).is_none(), "the oldest was evicted first");
    assert!(store.take(&second).is_some(), "the middle survives");
    assert!(store.take(&third).is_some(), "the newest survives");
  }

  /// The regression this covers: with a wall-clock stamp a backward jump
  /// made `now.saturating_sub(created_at)` zero, so an entry never expired
  /// until the clock caught up. Entries are now aged on the monotonic
  /// clock, which no wall-clock change can move.
  #[test]
  fn a_backward_wall_clock_jump_cannot_stall_expiry() {
    let ttl = Duration::from_millis(50);
    let store = PreviewStore::with_limits(ttl, 10, 1000, 10);
    let id = store.store(vec![fake_prepared(10)]).expect("stored");

    // The old rule, kept only as the regression model: after a jump back
    // below the creation stamp the wall-clock age saturates at zero.
    let created_at_ms = 1_000_000u64;
    let now_after_jump_ms = 400_000u64;
    assert_eq!(now_after_jump_ms.saturating_sub(created_at_ms), 0);

    // The monotonic stamp is unaffected by the simulated jump: aged past
    // the TTL, the entry still expires.
    backdate(&store, &id, ttl + Duration::from_millis(1));
    assert!(store.take(&id).is_none(), "still expires after the jump");
  }

  #[test]
  fn discard_releases_a_live_entry_and_is_idempotent() {
    let store = PreviewStore::new();
    let id = store.store(vec![fake_prepared(10)]).expect("stored");
    assert_eq!(store.size(), 1);
    assert!(store.discard(&id));
    assert_eq!(store.size(), 0);
    assert!(store.take(&id).is_none());
    assert!(!store.discard(&id));
  }
}
