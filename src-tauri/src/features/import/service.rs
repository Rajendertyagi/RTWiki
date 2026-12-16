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
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

struct PreviewEntry {
    prepareds: Vec<PreparedImport>,
    created_at: u64,
    /// Actual retained bytes: primary attachment plus every extracted image.
    bytes: usize,
}

struct Inner {
    /// Insertion order: the first entry is the oldest.
    entries: Vec<(String, PreviewEntry)>,
    total_bytes: usize,
}

/// The bounded, process-local preview store.
pub struct PreviewStore {
    inner: Mutex<Inner>,
    ttl_ms: u64,
    max_entries: usize,
    max_total_bytes: usize,
    max_files_per_preview: usize,
}

impl PreviewStore {
    pub fn new() -> Self {
        Self::with_limits(
            IMPORT_PREVIEW_TTL_MS,
            IMPORT_PREVIEW_MAX_ENTRIES,
            IMPORT_PREVIEW_MAX_TOTAL_BYTES,
            IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW,
        )
    }

    /// Explicit bounds (the Bun factory's parameters; tests use small values).
    pub fn with_limits(
        ttl_ms: u64,
        max_entries: usize,
        max_total_bytes: usize,
        max_files_per_preview: usize,
    ) -> Self {
        PreviewStore {
            inner: Mutex::new(Inner {
                entries: Vec::new(),
                total_bytes: 0,
            }),
            ttl_ms,
            max_entries,
            max_total_bytes,
            max_files_per_preview,
        }
    }

    /// Stores a prepared batch and returns its one-time id, or `None` when
    /// the batch has more files than a single preview may hold.
    pub fn store(&self, prepareds: Vec<PreparedImport>) -> Option<String> {
        let now = now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        self.sweep(&mut inner, now);
        if prepareds.len() > self.max_files_per_preview {
            return None;
        }
        let bytes: usize = prepareds
            .iter()
            .map(|prepared| {
                prepared.attachment.data.len()
                    + prepared
                        .images
                        .iter()
                        .map(|image| image.data.len())
                        .sum::<usize>()
            })
            .sum();
        // A single preview is admitted even when it alone exceeds the budget:
        // the multipart body limit already bounds one request.
        while !inner.entries.is_empty() && inner.total_bytes + bytes > self.max_total_bytes {
            let (_, removed) = inner.entries.remove(0);
            inner.total_bytes -= removed.bytes;
        }
        while inner.entries.len() >= self.max_entries {
            let (_, removed) = inner.entries.remove(0);
            inner.total_bytes -= removed.bytes;
        }
        let id = uuid::Uuid::new_v4().to_string();
        inner.entries.push((
            id.clone(),
            PreviewEntry {
                prepareds,
                created_at: now,
                bytes,
            },
        ));
        inner.total_bytes += bytes;
        Some(id)
    }

    /// Returns and removes a batch, or `None` when the id is unknown/expired.
    pub fn take(&self, id: &str) -> Option<Vec<PreparedImport>> {
        let now = now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        self.sweep(&mut inner, now);
        let index = inner.entries.iter().position(|(key, _)| key == id)?;
        let (_, entry) = inner.entries.remove(index);
        inner.total_bytes -= entry.bytes;
        Some(entry.prepareds)
    }

    /// Releases a cancelled preview. Returns true only when an entry was
    /// removed; idempotent otherwise.
    pub fn discard(&self, id: &str) -> bool {
        let now = now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        self.sweep(&mut inner, now);
        match inner.entries.iter().position(|(key, _)| key == id) {
            Some(index) => {
                let (_, entry) = inner.entries.remove(index);
                inner.total_bytes -= entry.bytes;
                true
            }
            None => false,
        }
    }

    /// Number of live entries (diagnostics and bounds tests).
    pub fn size(&self) -> usize {
        let now = now_ms();
        let mut inner = self.inner.lock().unwrap_or_else(|err| err.into_inner());
        self.sweep(&mut inner, now);
        inner.entries.len()
    }

    fn sweep(&self, inner: &mut Inner, now: u64) {
        let ttl = self.ttl_ms;
        let mut index = 0;
        while index < inner.entries.len() {
            if now.saturating_sub(inner.entries[index].1.created_at) > ttl {
                let (_, removed) = inner.entries.remove(index);
                inner.total_bytes -= removed.bytes;
            } else {
                index += 1;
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
        IngestWarning, PreparedAttachment, PreparedImage,
    };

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
                data: vec![0; byte_size],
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

    #[test]
    fn evicts_the_oldest_entries_until_the_byte_budget_is_met() {
        let store = PreviewStore::with_limits(10 * 60 * 1000, 10, 100, 10);
        let first = store.store(vec![fake_prepared(60)]).expect("stored");
        let second = store.store(vec![fake_prepared(60)]).expect("stored");
        assert!(store.take(&first).is_none());
        assert!(store.take(&second).is_some());
    }

    #[test]
    fn counts_extracted_image_bytes_toward_the_budget() {
        let store = PreviewStore::with_limits(10 * 60 * 1000, 10, 100, 10);
        let mut with_image = fake_prepared(10);
        with_image.images.push(PreparedImage {
            id: uuid::Uuid::new_v4().to_string(),
            mime_type: "image/png".to_string(),
            byte_size: 80,
            original_name: "i.png".to_string(),
            checksum: "i".to_string(),
            data: vec![0; 80],
        });
        let first = store.store(vec![with_image]).expect("stored");
        let second = store.store(vec![fake_prepared(20)]).expect("stored");
        assert!(store.take(&first).is_none());
        assert!(store.take(&second).is_some());
    }

    #[test]
    fn rejects_a_batch_with_more_files_than_a_preview_may_hold() {
        let store = PreviewStore::with_limits(10 * 60 * 1000, 10, 1000, 2);
        assert!(store
            .store(vec![fake_prepared(1), fake_prepared(1), fake_prepared(1)])
            .is_none());
        assert_eq!(store.size(), 0);
        assert!(store.store(vec![fake_prepared(1), fake_prepared(1)]).is_some());
        assert_eq!(store.size(), 1);
    }

    #[test]
    fn sweeps_expired_entries_on_take_and_discard() {
        let store = PreviewStore::with_limits(1, 10, 1000, 10);
        let a = store.store(vec![fake_prepared(10)]).expect("stored");
        assert_eq!(store.size(), 1);
        std::thread::sleep(std::time::Duration::from_millis(3));
        assert!(store.take(&a).is_none());
        assert_eq!(store.size(), 0);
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
