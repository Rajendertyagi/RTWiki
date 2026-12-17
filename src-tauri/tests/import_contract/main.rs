//! Phase 7 Round B: the full import-contract parity suite.
//!
//! Every case runs end-to-end through `build_router` (oneshot, no listener)
//! against a fresh migrated database, and is mirrored from one of Bun's import
//! and AI-attachment tests:
//!
//! | Bun test | Mirrored here |
//! |---|---|
//! | `tests/import-api.test.ts` | success envelope, media-type/size/source/parent refusals, no-store, fenced Markdown fidelity, long-name clamp, PDF default/convert |
//! | `tests/import-phase2.test.ts` | preview writes nothing, intent matrix (HTML, code, CSV, image attach, File Note), per-item rename, echoed-intent refusal, CSV warnings with all bytes kept |
//! | `tests/import-preview-confirm.test.ts` | parent relationship + override, parent disappearing before confirm, preview consumption/reuse/discard, injected bad descriptor, icon/color, preview-store bounds (unit tests live in `features/import/service.rs`) |
//! | `tests/import-policy.test.ts` / `import-naming.test.ts` | title clamp + format policy: unit tests in `features/import/pipeline.rs`; picker strings and `sanitizeFileName` belong to the shared/web code and are not backend behaviour |
//! | `tests/import-schema.test.ts` | the shared `ImportErrorCode` tuple against the Rust reason vocabulary |
//! | `tests/import-markdown-fidelity.test.ts` | fenced block byte-for-byte |
//! | `tests/import-preview-modal.test.ts`, `import-confirm-controller.test.ts` | **not mirrored**: React UI state, no server contract |
//! | `tests/ingest-file.test.ts` / `ingest-transaction.test.ts` | refusal classes at the HTTP boundary; embedded-image linking is a recorded Phase 6 renderer difference (see the Phase 7 results block) |
//! | `tests/attachment-ai-routes.test.ts` | metadata-only discovery, pagination refusals, Markdown envelope, bytes_unavailable, trashed exclusion, JSON-not-markup |
//! | `tests/attachment-text-contract.test.ts` | `/text` key set and no filename leak (also in `attachments_api`) |
//! | `tests/file-note-revision-atomic.test.ts` | stale/success/validation cases in `import_api`; the retained-revision protection is added here |
//! | `tests/attachments.test.ts` / `document-attachments.test.ts` | upload classes in `import_api`; the remaining serving cases are Phase 5 `attachments_api` |
//!
//! Multi-file all-or-nothing is already proven by
//! `import_api::multi_file_confirm_rolls_back_everything_on_one_failure` and is
//! not repeated here.

#[path = "../common/mod.rs"]
mod common;

mod envelopes;
mod preview_confirm;
mod routing;
mod ai_reads;
mod markdown;
mod manifest;
mod file_notes;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::documents::worker::ParserWorkerPool;
use rtwiki_lib::features::import::models::{
    IngestDependencies, IngestFileInput, IngestRejectionReason,
};
use rtwiki_lib::features::import::pipeline::prepare_import;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::time::timeout;
use tower::ServiceExt;

use common::{
  delete, file_part, get, multipart_body, multipart_content_type, post_json, post_multipart,
  text_part, Part, Response, HOST, ORIGIN, TIMEOUT,
};

const MISSING_UUID: &str = "00000000-0000-4000-8000-000000000000";

/// A real, valid 1x1 PNG.
const REAL_PNG: &[u8] = &[
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
  0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0xf8, 0xcf, 0x50,
  0x0f, 0x00, 0x03, 0x86, 0x01, 0x80, 0x5a, 0x34, 0x7d, 0x6b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
  0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn corpus(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/parser-corpus")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn png_with_dimensions(width: u32, height: u32) -> Vec<u8> {
    let mut png = REAL_PNG.to_vec();
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    png
}

struct Fixture {
    worker: Arc<DbWorker>,
    state: Arc<AppState>,
    router: axum::Router,
    _temp: common::TempDir,
}

fn make_fixture() -> Fixture {
    let temp = common::TempDir::new();
    let web_dir = temp.join("web");
    std::fs::create_dir_all(&web_dir).expect("web dir");
    std::fs::write(
        web_dir.join("index.html"),
        "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
    )
    .expect("index");
    let db_path = temp.join("data").join("rtwiki.sqlite");
    let attachments_dir = temp.join("data").join("attachments");
    let worker = Arc::new(
        DbWorker::start_blocking(db_path, attachments_dir, common::test_logger())
            .expect("db worker starts"),
    );
    let config = create_config(
        &temp.join("base"),
        CreateConfigOverrides {
            host: Some("127.0.0.1".to_string()),
            port: Some(8080),
        },
    );
    let pool = Arc::new(ParserWorkerPool::with_exe(
        PathBuf::from(env!("CARGO_BIN_EXE_rtwiki")),
        2,
    ));
    let state = Arc::new(
        AppState::new(config, web_dir, worker.clone(), common::test_logger())
            .with_parser_pool(pool),
    );
    let router = build_router(state.clone()).expect("build router");
    Fixture {
        worker,
        state,
        router,
        _temp: temp,
    }
}

// ---------------------------------------------------------------------------
// Database helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Counts {
    pages: i64,
    attachments: i64,
    import_sources: i64,
    search_index: i64,
    page_revisions: i64,
    operation_log: i64,
}

async fn counts(worker: &DbWorker) -> Counts {
    worker
        .submit(|conn| {
            let scalar = |table: &str| {
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
            };
            Ok(Counts {
                pages: scalar("pages")?,
                attachments: scalar("attachments")?,
                import_sources: scalar("import_sources")?,
                search_index: scalar("search_index")?,
                page_revisions: scalar("page_revisions")?,
                operation_log: scalar("operation_log")?,
            })
        })
        .await
        .expect("counts")
}

async fn scalar(worker: &DbWorker, sql: &'static str) -> i64 {
    worker
        .submit(move |conn| Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?))
        .await
        .expect("scalar")
}

async fn page_row(worker: &DbWorker, id: &str) -> Option<(String, String, Option<String>, i64)> {
    let id = id.to_string();
    worker
        .submit(move |conn| {
            let row = conn
                .query_row(
                    "SELECT page_type, content, parent_id, version FROM pages WHERE id = ?",
                    rusqlite::params![id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, i64>(3)?,
                        ))
                    },
                )
                .ok();
            Ok(row)
        })
        .await
        .expect("page row")
}

async fn enable_ai_tools(worker: &DbWorker) {
    worker
        .submit(|conn| {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES ('ai.tools', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![
                    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#
                ],
            )?;
            Ok(())
        })
        .await
        .expect("enable ai tools");
}

async fn upload(router: &axum::Router, name: &str, mime: &str, bytes: &[u8]) -> (String, Value) {
    let res = post_multipart(
        router,
        "/api/attachments",
        &[file_part("file", name, mime, bytes)],
    )
    .await;
    assert_eq!(
        res.status,
        StatusCode::CREATED,
        "upload {name}: {:?}",
        res.json()
    );
    let body = res.json();
    let id = body["attachment"]["id"]
        .as_str()
        .expect("attachment id")
        .to_string();
    (id, body)
}

async fn preview_id_of(preview: &Response) -> String {
    assert_eq!(
        preview.status,
        StatusCode::OK,
        "preview: {:?}",
        preview.json()
    );
    preview.json()["previewId"]
        .as_str()
        .expect("preview id")
        .to_string()
}

async fn confirm(router: &axum::Router, preview_id: &str, extra: Value) -> Response {
    let mut body = json!({"previewId": preview_id});
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            body[key] = value.clone();
        }
    }
    post_json(router, "/api/import/confirm", body).await
}

/// A minimal stored ZIP.
fn zip_with_entries(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut bytes: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let offset = bytes.len() as u32;
        let name = name.as_bytes();
        let crc = crc32(data);
        // Local header.
        bytes.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        bytes.extend_from_slice(&20u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&crc.to_le_bytes());
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(data);
        // Central directory entry.
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_offset = bytes.len() as u32;
    let cd_size = central.len() as u32;
    bytes.extend_from_slice(&central);
    bytes.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&cd_size.to_le_bytes());
    bytes.extend_from_slice(&cd_offset.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}
