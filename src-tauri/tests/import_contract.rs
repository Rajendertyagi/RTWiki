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

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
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
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(120);
const HOST: &str = "127.0.0.1:8080";
const ORIGIN: &str = "http://127.0.0.1:8080";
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
    let router = build_router(state.clone());
    Fixture {
        worker,
        state,
        router,
        _temp: temp,
    }
}

// ---------------------------------------------------------------------------
// Multipart builder + request helpers
// ---------------------------------------------------------------------------

enum Part {
    File {
        name: &'static str,
        filename: String,
        content_type: Option<String>,
        bytes: Vec<u8>,
    },
    Text {
        name: &'static str,
        value: String,
    },
}

fn file_part(name: &'static str, filename: &str, content_type: &str, bytes: &[u8]) -> Part {
    Part::File {
        name,
        filename: filename.to_string(),
        content_type: Some(content_type.to_string()),
        bytes: bytes.to_vec(),
    }
}

fn text_part(name: &'static str, value: impl Into<String>) -> Part {
    Part::Text {
        name,
        value: value.into(),
    }
}

const BOUNDARY: &str = "rtwiki-contract-boundary-9f2c";

fn multipart_body(parts: &[Part]) -> Vec<u8> {
    let mut body: Vec<u8> = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        match part {
            Part::File {
                name,
                filename,
                content_type,
                bytes,
            } => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n"
                    )
                    .as_bytes(),
                );
                if let Some(content_type) = content_type {
                    body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
                }
                body.extend_from_slice(b"\r\n");
                body.extend_from_slice(bytes);
                body.extend_from_slice(b"\r\n");
            }
            Part::Text { name, value } => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
                body.extend_from_slice(value.as_bytes());
                body.extend_from_slice(b"\r\n");
            }
        }
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn multipart_content_type() -> String {
    format!("multipart/form-data; boundary={BOUNDARY}")
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!(
                "body must be JSON: {err}; body: {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

async fn send(
    router: &axum::Router,
    method: Method,
    path: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("{ORIGIN}{path}"))
        .header("host", HOST);
    if let Some(content_type) = content_type {
        builder = builder.header("content-type", content_type);
    }
    let request = builder.body(Body::from(body)).expect("build request");
    let response = timeout(TIMEOUT, router.clone().oneshot(request))
        .await
        .expect("oneshot must not time out")
        .expect("oneshot must succeed");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = timeout(
        TIMEOUT,
        axum::body::to_bytes(response.into_body(), 512 * 1024 * 1024),
    )
    .await
    .expect("collect must not time out")
    .expect("collect body");
    Response {
        status,
        headers,
        body: bytes.to_vec(),
    }
}

async fn post_multipart(router: &axum::Router, path: &str, parts: &[Part]) -> Response {
    send(
        router,
        Method::POST,
        path,
        Some(&multipart_content_type()),
        multipart_body(parts),
    )
    .await
}

async fn post_json(router: &axum::Router, path: &str, body: Value) -> Response {
    send(
        router,
        Method::POST,
        path,
        Some("application/json"),
        body.to_string().into_bytes(),
    )
    .await
}

async fn get(router: &axum::Router, path: &str) -> Response {
    send(router, Method::GET, path, None, Vec::new()).await
}

async fn delete(router: &axum::Router, path: &str) -> Response {
    send(router, Method::DELETE, path, None, Vec::new()).await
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

// ---------------------------------------------------------------------------
// Success envelope + Markdown fidelity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_success_envelope_and_markdown_fidelity() {
    let fx = make_fixture();
    // The exact regression `import-markdown-fidelity.test.ts` pins: a fenced
    // block survives with its blank lines, never whitespace-collapsed.
    const FENCED: &str = "# H\n\n- a\n- b\n\n```js\ncode\n```";
    let res = post_multipart(
        &fx.router,
        "/api/import",
        &[file_part("file", "fenced.md", "text/markdown", FENCED.as_bytes())],
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
    assert_eq!(res.header("content-type"), Some("application/json"));
    assert_eq!(res.header("cache-control"), Some("no-store"));
    let body = res.json();
    assert_eq!(body["page"]["title"], json!("fenced"));
    assert_eq!(body["page"]["pageType"], json!("markdown"));
    assert_eq!(body["attachment"]["mimeType"], json!("text/markdown"));
    assert_eq!(body["provenance"]["sourceKind"], json!("file"));
    assert_eq!(body["provenance"]["originalName"], json!("fenced.md"));
    assert_eq!(body["provenance"]["pageId"], body["page"]["id"]);
    assert_eq!(body["warnings"], json!([]));

    let page_id = body["page"]["id"].as_str().expect("page id");
    let (page_type, content, _, _) = page_row(&fx.worker, page_id).await.expect("page");
    assert_eq!(page_type, "markdown");
    let parsed: Value = serde_json::from_str(&content).expect("canonical content");
    assert_eq!(parsed["version"], json!(1));
    assert_eq!(parsed["markdown"], json!(FENCED));
    // The response is the stored record, not a second serialization.
    assert_eq!(body["page"]["content"], json!(content));
    assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM import_sources").await, 1);
    assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM search_index").await, 1);

    // A 250-character file name clamps to the title ceiling at the route.
    let long_name = format!("{}.md", "a".repeat(250));
    let res = post_multipart(
        &fx.router,
        "/api/import",
        &[file_part("file", &long_name, "text/markdown", b"# Long")],
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
    let title = res.json()["page"]["title"].as_str().expect("title").to_string();
    assert_eq!(title.chars().count(), 200);

    // The same clamp in preview and in the confirmed page (Bun asserts the
    // two agree so the UI cannot promise a title the write then shortens).
    let long_name = format!("{}.md", "b".repeat(250));
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", &long_name, "text/markdown", b"# Long")],
    )
    .await;
    let preview_body = preview.json();
    let preview_title = preview_body["pages"][0]["title"]
        .as_str()
        .expect("title")
        .to_string();
    assert_eq!(preview_title.chars().count(), 200);
    let preview_id = preview_body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    let page_id = confirmed.json()["pages"][0]["id"].as_str().expect("id").to_string();
    let stored_title: String = fx
        .worker
        .submit(move |conn| {
            Ok(conn.query_row(
                "SELECT title FROM pages WHERE id = ?",
                rusqlite::params![page_id],
                |row| row.get::<_, String>(0),
            )?)
        })
        .await
        .expect("stored title");
    assert_eq!(stored_title, preview_title);
    assert_eq!(stored_title.chars().count(), 200);
}

// ---------------------------------------------------------------------------
// Refusal matrix, with the no-orphan assertion after every class
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_refusal_matrix_leaves_no_orphans() {
    let fx = make_fixture();
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    let oversized = png_with_dimensions(20_000, 20_000);
    let over_limit = format!("# Long\n\n{}", "x".repeat(100_001));
    let legacy = corpus("legacy.doc");
    let encrypted = corpus("encrypted.docx");
    // A structurally valid DOCX whose body has no text: detection succeeds,
    // conversion has nothing to produce.
    let empty_docx = zip_with_entries(&[
        (
            "[Content_Types].xml",
            b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>".to_vec(),
        ),
        (
            "_rels/.rels",
            b"<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>".to_vec(),
        ),
        (
            "word/document.xml",
            b"<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body></w:body></w:document>".to_vec(),
        ),
    ]);

    struct Case<'a> {
        label: &'a str,
        parts: Vec<Part>,
        status: StatusCode,
        code: &'a str,
    }

    let cases = vec![
        Case {
            label: "no file",
            parts: vec![text_part("title", "x")],
            status: StatusCode::BAD_REQUEST,
            code: "no_file",
        },
        Case {
            label: "empty file",
            parts: vec![file_part("file", "empty.md", "text/markdown", b"")],
            status: StatusCode::BAD_REQUEST,
            code: "empty",
        },
        Case {
            label: "invalid title",
            parts: vec![
                file_part("file", "x.md", "text/markdown", b"# x"),
                text_part("title", ""),
            ],
            status: StatusCode::BAD_REQUEST,
            code: "invalid_field",
        },
        Case {
            label: "malformed parent id",
            parts: vec![
                file_part("file", "x.md", "text/markdown", b"# x"),
                text_part("parentId", "not-a-uuid"),
            ],
            status: StatusCode::BAD_REQUEST,
            code: "invalid_field",
        },
        Case {
            label: "missing parent",
            parts: vec![
                file_part("file", "x.md", "text/markdown", b"# x"),
                text_part("parentId", MISSING_UUID),
            ],
            status: StatusCode::NOT_FOUND,
            code: "parent_not_found",
        },
        Case {
            label: "paste source",
            parts: vec![
                file_part("file", "x.md", "text/markdown", b"# x"),
                text_part("source", json!({"kind": "paste"}).to_string()),
            ],
            status: StatusCode::BAD_REQUEST,
            code: "unsupported_source",
        },
        Case {
            label: "api source",
            parts: vec![
                file_part("file", "x.md", "text/markdown", b"# x"),
                text_part("source", json!({"kind": "api"}).to_string()),
            ],
            status: StatusCode::BAD_REQUEST,
            code: "unsupported_source",
        },
        Case {
            label: "unsupported bytes",
            parts: vec![file_part("file", "thing.bin", "application/octet-stream", &[1, 2, 3, 4])],
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: "unsupported_type",
        },
        Case {
            label: "svg",
            parts: vec![file_part("file", "evil.png", "image/png", svg)],
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: "svg_not_supported",
        },
        Case {
            label: "too many pixels",
            parts: vec![file_part("file", "huge.png", "image/png", &oversized)],
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "too_many_pixels",
        },
        Case {
            label: "text too long",
            parts: vec![file_part("file", "huge.md", "text/markdown", over_limit.as_bytes())],
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "text_too_long",
        },
        Case {
            label: "image as note",
            parts: vec![
                file_part("file", "photo.png", "image/png", REAL_PNG),
                text_part("intent", "convert"),
            ],
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "conversion_failed",
        },
        Case {
            label: "legacy convert",
            parts: vec![
                file_part("file", "old.doc", "application/msword", &legacy),
                text_part("intent", "convert"),
            ],
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "conversion_failed",
        },
        Case {
            label: "password protected",
            parts: vec![file_part(
                "file",
                "locked.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &encrypted,
            )],
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "password_protected",
        },
        Case {
            label: "document with no text",
            parts: vec![
                file_part(
                    "file",
                    "empty.docx",
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                    &empty_docx,
                ),
                text_part("intent", "convert"),
            ],
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "conversion_failed",
        },
    ];

    for case in cases {
        let before = counts(&fx.worker).await;
        let res = post_multipart(&fx.router, "/api/import", &case.parts).await;
        assert_eq!(res.status, case.status, "{}: {:?}", case.label, res.json());
        assert_eq!(res.json()["code"], json!(case.code), "{}", case.label);
        assert!(
            res.json()["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{}: an actionable message is required: {:?}",
            case.label,
            res.json()
        );
        assert_eq!(
            counts(&fx.worker).await,
            before,
            "{}: a refused import must leave no orphan attachment, page, provenance or index row",
            case.label
        );
    }

    // The same empty container is a valid *attachment*: detection succeeds and
    // only conversion refuses, exactly Bun's stage split.
    let (empty_id, empty_body) = upload(
        &fx.router,
        "empty.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        &empty_docx,
    )
    .await;
    assert_eq!(empty_body["attachment"]["kind"], json!("document"));
    let text = get(&fx.router, &format!("/api/attachments/{empty_id}/text")).await;
    assert_eq!(text.json()["text"], json!(""));
    assert_eq!(text.json()["extracted"], json!(false));

    // A non-multipart body is refused before any field is read.
    let before = counts(&fx.worker).await;
    let wrong_media = post_json(&fx.router, "/api/import", json!({"file": "not a file"})).await;
    assert_eq!(wrong_media.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(wrong_media.json()["code"], json!("wrong_media_type"));
    assert_eq!(counts(&fx.worker).await, before);

    // The declared-size refusal happens before the body is read.
    let before = counts(&fx.worker).await;
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("{ORIGIN}/api/import"))
        .header("host", HOST)
        .header("content-type", multipart_content_type())
        .header("content-length", (100 * 1024 * 1024i64 + 1).to_string())
        .body(Body::from(multipart_body(&[file_part(
            "file",
            "note.md",
            "text/markdown",
            b"# Note",
        )])))
        .expect("request");
    let response = timeout(TIMEOUT, fx.router.clone().oneshot(request))
        .await
        .expect("oneshot")
        .expect("response");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        json!({"error": "That file is too large", "code": "too_large"})
    );
    assert_eq!(counts(&fx.worker).await, before);

    // The plain-zip refusal (no `.rtwiki.zip` package support) is covered by
    // `import_api::rtwiki_zip_is_not_a_package_import`.
}

#[tokio::test]
async fn failed_provenance_write_rolls_back_and_leaves_no_open_transaction() {
    let fx = make_fixture();
    // A trigger that aborts every provenance write forces the LAST step of the
    // one transaction to fail deterministically (Bun's ingest-transaction test
    // does the same) without touching production code.
    fx.worker
        .submit(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_provenance BEFORE INSERT ON import_sources
                 BEGIN SELECT RAISE(ABORT, 'forced provenance failure'); END",
            )?;
            Ok(())
        })
        .await
        .expect("create trigger");
    let before = counts(&fx.worker).await;
    let res = post_multipart(
        &fx.router,
        "/api/import",
        &[file_part("file", "tx.txt", "text/plain", b"transaction body")],
    )
    .await;
    assert_eq!(
        res.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{:?}",
        res.json()
    );
    assert_eq!(
        res.json(),
        json!({"error": "The import could not be completed.", "code": "internal"})
    );
    assert_eq!(counts(&fx.worker).await, before, "the whole import rolled back");
    assert_eq!(scalar(&fx.worker, "SELECT count(*) FROM import_sources").await, 0);
    assert_eq!(
        scalar(&fx.worker, "SELECT count(*) FROM pages WHERE title = 'tx'").await,
        0
    );

    // The rollback released the write lock: a later import must succeed. If the
    // failed one had left the connection in a transaction, BEGIN IMMEDIATE
    // would fail instead.
    fx.worker
        .submit(|conn| {
            conn.execute_batch("DROP TRIGGER fail_provenance")?;
            Ok(())
        })
        .await
        .expect("drop trigger");
    let res = post_multipart(
        &fx.router,
        "/api/import",
        &[file_part("file", "after.txt", "text/plain", b"after")],
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
}

// ---------------------------------------------------------------------------
// Preview/confirm: writes, parent semantics, consumption and revalidation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn preview_confirm_commit_and_parent_semantics() {
    let fx = make_fixture();
    let parent = post_json(
        &fx.router,
        "/api/pages",
        json!({"title": "Parent", "content": "[]"}),
    )
    .await;
    assert_eq!(parent.status, StatusCode::CREATED);
    let parent_id = parent.json()["page"]["id"].as_str().expect("id").to_string();

    let before = counts(&fx.worker).await;
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "a.md", "text/markdown", b"# A"),
            file_part("file", "b.md", "text/markdown", b"# B"),
            text_part("parentId", parent_id.clone()),
        ],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    assert_eq!(
        counts(&fx.worker).await,
        before,
        "preview must write nothing"
    );

    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    let body = confirmed.json();
    let pages = body["pages"].as_array().expect("pages");
    assert_eq!(pages.len(), 2);
    for page in pages {
        assert_eq!(page["parentId"], json!(parent_id));
    }
    let after = counts(&fx.worker).await;
    assert_eq!(after.pages, before.pages + 2);
    assert_eq!(after.attachments, before.attachments + 2);
    assert_eq!(after.import_sources, before.import_sources + 2);
    assert_eq!(after.search_index, before.search_index + 2);

    // An explicit parentId at confirm overrides the preview's value; `null`
    // means root.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "override.md", "text/markdown", b"# Override")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let confirmed = confirm(
        &fx.router,
        &preview_id,
        json!({"parentId": parent_id.clone()}),
    )
    .await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["pages"][0]["parentId"], json!(parent_id));

    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "root.md", "text/markdown", b"# Root")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let confirmed = confirm(&fx.router, &preview_id, json!({"parentId": null})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["pages"][0]["parentId"], Value::Null);
}

#[tokio::test]
async fn preview_confirm_rolls_back_when_parent_disappears() {
    let fx = make_fixture();
    let parent = post_json(
        &fx.router,
        "/api/pages",
        json!({"title": "Doomed parent", "content": "[]"}),
    )
    .await;
    let parent_id = parent.json()["page"]["id"].as_str().expect("id").to_string();
    let before = counts(&fx.worker).await;

    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "r1.md", "text/markdown", b"# R1"),
            file_part("file", "r2.md", "text/markdown", b"# R2"),
            text_part("parentId", parent_id.clone()),
        ],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    assert_eq!(counts(&fx.worker).await, before);

    // The parent is trashed after preview; the create validates it inside the
    // confirm transaction, so the whole batch (including the first item, which
    // was already written) must roll back.
    fx.worker
        .submit(move |conn| {
            conn.execute(
                "UPDATE pages SET deleted_at = '2026-12-16T00:00:00.000Z' WHERE id = ?",
                rusqlite::params![parent_id],
            )?;
            Ok(())
        })
        .await
        .expect("trash parent");

    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::NOT_FOUND, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["code"], json!("parent_not_found"));
    assert_eq!(counts(&fx.worker).await, before);
}

#[tokio::test]
async fn confirm_consumes_the_preview_and_refuses_bad_overrides() {
    let fx = make_fixture();

    // Unknown id.
    let before = counts(&fx.worker).await;
    let unknown = confirm(&fx.router, MISSING_UUID, json!({})).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown.json()["code"], json!("invalid_field"));
    assert_eq!(counts(&fx.worker).await, before);

    // A rename that violates the page-title schema writes nothing.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "x.md", "text/markdown", b"# x")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let bad = confirm(&fx.router, &preview_id, json!({"items": [{"title": ""}]})).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{:?}", bad.json());
    assert_eq!(bad.json()["code"], json!("invalid_field"));
    assert_eq!(counts(&fx.worker).await, before);

    // The preview was consumed by the failed confirm (Bun takes it first), so
    // the same id is now expired. Preview again for the echo check.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "echo.md", "text/markdown", b"# Echo")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let echoed = confirm(&fx.router, &preview_id, json!({"items": [{"intent": "attach"}]})).await;
    assert_eq!(echoed.status, StatusCode::BAD_REQUEST, "{:?}", echoed.json());
    assert_eq!(echoed.json()["error"], json!("The import intent changed. Preview the file again."));
    assert_eq!(counts(&fx.worker).await, before);

    // Discard releases a preview; a later confirm writes nothing.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "discard.md", "text/markdown", b"# Discard")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let discarded = delete(&fx.router, &format!("/api/import/preview/{preview_id}")).await;
    assert_eq!(discarded.status, StatusCode::OK);
    assert_eq!(discarded.json(), json!({"ok": true}));
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::BAD_REQUEST);
    assert_eq!(confirmed.json()["code"], json!("invalid_field"));
    assert_eq!(counts(&fx.worker).await, before);

    // Idempotent discard of an unknown id.
    let again = delete(&fx.router, &format!("/api/import/preview/{MISSING_UUID}")).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.json(), json!({"ok": true}));

    // Reuse: a successful confirm cannot be replayed.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "once.md", "text/markdown", b"# Once")],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let first = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.json());
    let after_first = counts(&fx.worker).await;
    let second = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(second.status, StatusCode::BAD_REQUEST);
    assert_eq!(counts(&fx.worker).await, after_first);
}

#[tokio::test]
async fn confirm_rejects_an_injected_bad_descriptor() {
    let fx = make_fixture();
    // A descriptor that cannot be produced through /preview (its field schema
    // rejects the title) but could only arrive through a drifted store: the
    // confirm-time revalidation must refuse it before any write.
    let deps = IngestDependencies::new(fx.state.parser_pool.clone());
    let prepared = prepare_import(
        &IngestFileInput {
            source_kind: "file".to_string(),
            bytes: b"# Bad\n\nbody".to_vec().into(),
            reported_type: Some("text/markdown".to_string()),
            original_name: "bad.md".to_string(),
            title: None,
            parent_id: None,
            create_page: true,
            intent: None,
            target_type: None,
            icon: None,
            color: None,
            content: None,
            attach_to_page: None,
            apply_routing_defaults: true,
        },
        &deps,
    )
    .await
    .expect("prepared");
    let mut prepared = prepared;
    prepared.page.as_mut().expect("page").title = String::new();
    let preview_id = fx
        .state
        .preview_store
        .store(vec![prepared])
        .expect("stored");

    let before = counts(&fx.worker).await;
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::BAD_REQUEST, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["code"], json!("invalid_field"));
    assert_eq!(counts(&fx.worker).await, before);
}

// ---------------------------------------------------------------------------
// Intent matrix and CSV warnings
// ---------------------------------------------------------------------------

#[tokio::test]
async fn preview_echoes_intent_and_confirm_creates_the_matching_page() {
    let fx = make_fixture();

    // Old client (no intent): Markdown page.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "old.md", "text/markdown", b"# Old\n\nclient")],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["intent"], json!("convert"));
    assert_eq!(body["pages"][0]["targetType"], json!("markdown"));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED);
    assert_eq!(confirmed.json()["pages"][0]["pageType"], json!("markdown"));

    // HTML: native HTML page, scripts disabled, warning echoed.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part(
            "file",
            "page.html",
            "text/html",
            b"<html><script>alert(1)</script></html>",
        )],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["targetType"], json!("html"));
    assert!(body["pages"][0]["warnings"]
        .as_array()
        .is_some_and(|w| w.iter().any(|w| w["code"] == json!("html_scripts_disabled"))));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    let page_id = confirmed.json()["pages"][0]["id"].as_str().expect("id").to_string();
    let (page_type, content, _, _) = page_row(&fx.worker, &page_id).await.expect("page");
    assert_eq!(page_type, "html");
    let parsed: Value = serde_json::from_str(&content).expect("content");
    assert_eq!(parsed["jsEnabled"], json!(false));

    // Source code: inert Code Note with the extension's language.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "solver.py", "text/plain", b"print(1)\n")],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["targetType"], json!("code"));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    let page_id = confirmed.json()["pages"][0]["id"].as_str().expect("id").to_string();
    let (_, content, _, _) = page_row(&fx.worker, &page_id).await.expect("page");
    let parsed: Value = serde_json::from_str(&content).expect("content");
    assert_eq!(parsed["language"], json!("python"));
    assert_eq!(parsed["source"], json!("print(1)\n"));

    // A PDF named .txt is routed by its bytes, never as plain text. Whether
    // the truncated PDF parses or is refused, the result must not be a
    // Markdown page preview (Bun's own assertion is conditional for the same
    // reason).
    let truncated_pdf: &[u8] = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n";
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "notes.txt", "text/plain", truncated_pdf)],
    )
    .await;
    let body = preview.json();
    assert!(
        body["pages"].is_null() || body["pages"][0]["targetType"] != json!("markdown"),
        "a PDF named .txt must never take the text route: {body}"
    );

    // Image: attach by default, no page and no provenance.
    let before = counts(&fx.worker).await;
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "photo.png", "image/png", REAL_PNG)],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["intent"], json!("attach"));
    assert_eq!(body["pages"][0]["targetType"], Value::Null);
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED);
    assert_eq!(confirmed.json()["pages"], json!([]));
    let after = counts(&fx.worker).await;
    assert_eq!(after.pages, before.pages);
    assert_eq!(after.import_sources, before.import_sources);
    assert_eq!(after.attachments, before.attachments + 1);

    // File Note: provenance reflects the original import, not the rename.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "source.md", "text/markdown", b"body"),
            text_part("intent", "file-note"),
        ],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["targetType"], json!("file"));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({"items": [{"title": "My note"}]})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    let page_id = confirmed.json()["pages"][0]["id"].as_str().expect("id").to_string();
    let (page_type, content, _, _) = page_row(&fx.worker, &page_id).await.expect("page");
    assert_eq!(page_type, "file");
    let parsed: Value = serde_json::from_str(&content).expect("content");
    assert!(parsed["attachmentUrl"]
        .as_str()
        .is_some_and(|url| url.starts_with("/api/attachments/")));
    let provenance = fx
        .worker
        .submit(move |conn| {
            Ok(conn.query_row(
                "SELECT original_name FROM import_sources WHERE page_id = ?",
                rusqlite::params![page_id],
                |row| row.get::<_, String>(0),
            )?)
        })
        .await
        .expect("provenance");
    assert_eq!(provenance, "source.md");
    // The rename changes the page title only: the attachment keeps the
    // original file name.
    let attachment_name: String = fx
        .worker
        .submit(|conn| {
            Ok(conn.query_row(
                "SELECT original_name FROM attachments ORDER BY rowid DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )?)
        })
        .await
        .expect("attachment name");
    assert_eq!(attachment_name, "source.md");

    // Icon/colour reach the committed page.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "styled.md", "text/markdown", b"# Styled"),
            text_part("icon", "star"),
            text_part("color", "blue"),
        ],
    )
    .await;
    let preview_id = preview_id_of(&preview).await;
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["pages"][0]["icon"], json!("star"));
    assert_eq!(confirmed.json()["pages"][0]["color"], json!("blue"));
}

#[tokio::test]
async fn routing_edges_match_bun() {
    let fx = make_fixture();

    // A misleading extension warns, but the detected bytes decide the route.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "photo.txt", "text/plain", REAL_PNG)],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["intent"], json!("attach"));
    assert_eq!(body["pages"][0]["targetType"], Value::Null);
    assert_eq!(body["pages"][0]["mimeType"], json!("image/png"));
    assert!(body["pages"][0]["warnings"]
        .as_array()
        .is_some_and(|warnings| warnings.iter().any(|w| w["code"] == json!("extension_mismatch"))));

    // Legacy binary Office attaches by default: stored view-only, no page.
    let legacy = corpus("legacy.doc");
    let before = counts(&fx.worker).await;
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "old.doc", "application/msword", &legacy)],
    )
    .await;
    let body = preview.json();
    assert_eq!(body["pages"][0]["intent"], json!("attach"));
    assert_eq!(body["pages"][0]["targetType"], Value::Null);
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    assert_eq!(confirmed.json()["pages"], json!([]));
    let after = counts(&fx.worker).await;
    assert_eq!(after.pages, before.pages);
    assert_eq!(after.attachments, before.attachments + 1);
}

#[tokio::test]
async fn re_preview_returns_a_new_id_and_echoes_item_overrides() {
    let fx = make_fixture();
    let before = counts(&fx.worker).await;
    let first = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "original.md", "text/markdown", b"# Original")],
    )
    .await;
    let first_body = first.json();
    let first_id = first_body["previewId"].as_str().expect("id").to_string();
    assert_eq!(first_body["pages"][0]["intent"], json!("convert"));
    assert_eq!(first_body["pages"][0]["targetType"], json!("markdown"));

    // The user changed intent/target and typed a rename: a fresh preview
    // reflects the new choices under a new id.
    let second = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "original.md", "text/markdown", b"# Original"),
            text_part(
                "items",
                json!([{"intent": "file-note", "targetType": "file", "title": "Renamed Note"}])
                    .to_string(),
            ),
        ],
    )
    .await;
    let second_body = second.json();
    let second_id = second_body["previewId"].as_str().expect("id").to_string();
    assert_ne!(second_id, first_id);
    assert_eq!(second_body["pages"][0]["intent"], json!("file-note"));
    assert_eq!(second_body["pages"][0]["targetType"], json!("file"));
    assert_eq!(second_body["pages"][0]["title"], json!("Renamed Note"));

    // The old preview is discarded by the client; confirming it writes nothing.
    let discarded = delete(&fx.router, &format!("/api/import/preview/{first_id}")).await;
    assert_eq!(discarded.status, StatusCode::OK);
    let stale = confirm(&fx.router, &first_id, json!({})).await;
    assert_eq!(stale.status, StatusCode::BAD_REQUEST);
    assert_eq!(stale.json()["code"], json!("invalid_field"));
    assert_eq!(counts(&fx.worker).await, before);
    let cleanup = delete(&fx.router, &format!("/api/import/preview/{second_id}")).await;
    assert_eq!(cleanup.status, StatusCode::OK);
}

#[tokio::test]
async fn csv_warnings_and_full_bytes_are_kept() {
    let fx = make_fixture();
    let malformed = "a,b\n\"unterminated,row";
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "bad.csv", "text/csv", malformed.as_bytes())],
    )
    .await;
    let body = preview.json();
    assert!(body["pages"][0]["warnings"]
        .as_array()
        .is_some_and(|w| w.iter().any(|w| w["code"] == json!("csv/parse_fallback"))));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    let stored_bytes = scalar(
        &fx.worker,
        "SELECT byte_size FROM attachments ORDER BY rowid DESC LIMIT 1",
    )
    .await;
    assert_eq!(stored_bytes, malformed.len() as i64);

    let rows = (0..rtwiki_lib::core::config::CSV_TABLE_MAX_ROWS + 5)
        .map(|i| format!("r{i},v{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let oversized = format!("name,value\n{rows}");
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[file_part("file", "big.csv", "text/csv", oversized.as_bytes())],
    )
    .await;
    let body = preview.json();
    assert!(body["pages"][0]["warnings"]
        .as_array()
        .is_some_and(|w| w.iter().any(|w| w["code"] == json!("csv/truncated"))));
    let preview_id = body["previewId"].as_str().expect("id").to_string();
    let confirmed = confirm(&fx.router, &preview_id, json!({})).await;
    assert_eq!(confirmed.status, StatusCode::CREATED, "{:?}", confirmed.json());
    let stored_bytes = scalar(
        &fx.worker,
        "SELECT byte_size FROM attachments ORDER BY rowid DESC LIMIT 1",
    )
    .await;
    assert_eq!(stored_bytes, oversized.len() as i64);
}

#[tokio::test]
async fn preview_uses_first_repeated_field_while_import_uses_last() {
    let fx = make_fixture();
    // Hono: `parseBody({all:true})` + `firstString` on preview, plain
    // `parseBody()` (last value wins) on the single-file route. Preserved
    // rather than unified.
    let preview = post_multipart(
        &fx.router,
        "/api/import/preview",
        &[
            file_part("file", "one.md", "text/markdown", b"# One"),
            text_part("title", "first title"),
            text_part("title", "second title"),
        ],
    )
    .await;
    assert_eq!(
        preview.json()["pages"][0]["title"],
        json!("first title"),
        "preview takes the first repeated value"
    );

    let imported = post_multipart(
        &fx.router,
        "/api/import",
        &[
            file_part("file", "two.md", "text/markdown", b"# Two"),
            text_part("title", "first title"),
            text_part("title", "second title"),
        ],
    )
    .await;
    assert_eq!(imported.status, StatusCode::CREATED, "{:?}", imported.json());
    assert_eq!(
        imported.json()["page"]["title"],
        json!("second title"),
        "the single-file route takes the last repeated value"
    );
}

// ---------------------------------------------------------------------------
// AI document reads: JSON text, never executable markup
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_document_reads_are_json_text_never_markup() {
    let fx = make_fixture();
    const HOSTILE: &str = "<script>alert(1)</script><p>Hello &amp; bye</p>";
    let (id, _) = upload(&fx.router, "page.html", "text/html", HOSTILE.as_bytes()).await;

    let text = get(&fx.router, &format!("/api/attachments/{id}/text")).await;
    assert_eq!(text.status, StatusCode::OK);
    assert_eq!(
        text.header("content-type"),
        Some("application/json"),
        "the AI read is JSON, never text/html"
    );
    let body = text.json();
    assert_eq!(body["text"], json!(HOSTILE), "markup is preserved as text data");
    assert_eq!(body["kind"], json!("document"));
    assert_eq!(body["format"], json!("html"));
    assert_eq!(body["extracted"], json!(true));

    let markdown = get(&fx.router, &format!("/api/attachments/{id}/markdown")).await;
    assert_eq!(markdown.status, StatusCode::OK);
    assert_eq!(markdown.header("content-type"), Some("application/json"));
    // The raw body is a JSON object, so a browser can never parse it as HTML...
    assert!(
        markdown.body.starts_with(b"{"),
        "raw body must be a JSON object: {}",
        String::from_utf8_lossy(&markdown.body)
    );
    // ...and the HTML survives inside the JSON string, unescaped but inert.
    assert_eq!(markdown.json()["markdown"], json!(HOSTILE));

    // A hostile extracted text in a document block is served the same way.
    let (id, _) = upload(
        &fx.router,
        "evil.txt",
        "text/plain",
        b"<img src=x onerror=alert(1)>",
    )
    .await;
    let text = get(&fx.router, &format!("/api/attachments/{id}/text")).await;
    assert_eq!(text.header("content-type"), Some("application/json"));
    assert_eq!(text.json()["text"], json!("<img src=x onerror=alert(1)>"));
}

// ---------------------------------------------------------------------------
// AI attachment discovery: metadata only, living only, bounded window
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_attachment_discovery_is_metadata_only_and_living() {
    let fx = make_fixture();
    let (png_id, _) = upload(&fx.router, "pixel.png", "image/png", REAL_PNG).await;
    let (doc_id, doc_body) = upload(
        &fx.router,
        "notes.txt",
        "text/plain",
        b"cell biology notes",
    )
    .await;
    assert_eq!(doc_body["attachment"]["kind"], json!("document"));

    // A page referencing png twice, the document, a missing id and (later) a
    // trashed attachment.
    let content = json!({
        "version": 1,
        "markdown": format!(
            "x /api/attachments/{png_id}/view y /api/attachments/{doc_id} z /api/attachments/{png_id} m /api/attachments/{MISSING_UUID}"
        )
    })
    .to_string();
    let created = post_json(
        &fx.router,
        "/api/pages",
        json!({"title": "AI discovery probe", "pageType": "markdown", "content": content}),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.json());
    let page_id = created.json()["page"]["id"].as_str().expect("id").to_string();

    let res = get(&fx.router, &format!("/api/pages/{page_id}/attachments")).await;
    assert_eq!(res.status, StatusCode::OK, "{:?}", res.json());
    let body = res.json();
    assert_eq!(body["total"], json!(2));
    let entries = body["attachments"].as_array().expect("attachments");
    assert_eq!(entries[0]["id"], json!(png_id), "reference order");
    assert_eq!(entries[1]["id"], json!(doc_id));
    assert_eq!(entries[0]["hasExtractedText"], json!(false));
    assert_eq!(entries[1]["hasExtractedText"], json!(true));
    // Metadata only: exactly the six ADR-057 fields, no bytes or text.
    let mut keys: Vec<&str> = entries[1]
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        ["byteSize", "hasExtractedText", "id", "kind", "mimeType", "originalName"]
    );

    // Unknown and trashed pages answer 404.
    let missing = get(&fx.router, &format!("/api/pages/{MISSING_UUID}/attachments")).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(missing.json(), json!({"error": "Page not found"}));
    let trashed_page = delete(&fx.router, &format!("/api/pages/{page_id}")).await;
    assert_eq!(trashed_page.status, StatusCode::OK);
    let trashed = get(&fx.router, &format!("/api/pages/{page_id}/attachments")).await;
    assert_eq!(trashed.status, StatusCode::NOT_FOUND);

    // Trashing the image removes it from both lists but keeps the document.
    let trashed_attachment = delete(&fx.router, &format!("/api/attachments/{png_id}")).await;
    assert_eq!(trashed_attachment.status, StatusCode::OK);
    let restored_page = post_json(
        &fx.router,
        "/api/pages",
        json!({"title": "Second probe", "pageType": "markdown",
               "content": json!({"version": 1, "markdown": format!("/api/attachments/{png_id} /api/attachments/{doc_id}")}).to_string()}),
    )
    .await;
    let second_page_id = restored_page.json()["page"]["id"].as_str().expect("id").to_string();
    let page_list = get(&fx.router, &format!("/api/pages/{second_page_id}/attachments")).await;
    let page_list = page_list.json();
    assert_eq!(page_list["total"], json!(1));
    assert_eq!(page_list["attachments"][0]["id"], json!(doc_id));

    let global = get(&fx.router, "/api/attachments?limit=100").await;
    assert_eq!(global.status, StatusCode::OK);
    let global = global.json();
    assert!(!global["attachments"]
        .as_array()
        .expect("attachments")
        .iter()
        .any(|entry| entry["id"] == json!(png_id)));
    assert_eq!(global["total"], json!(1), "only the living document remains");

    // The window is bounded and refused, not clamped.
    let first = get(&fx.router, "/api/attachments?limit=1&offset=0").await;
    let first_id = first.json()["attachments"][0]["id"].clone();
    let second = get(&fx.router, "/api/attachments?limit=1&offset=1").await;
    assert_ne!(second.json()["attachments"][0]["id"], first_id);
    for query in ["limit=0", "limit=101", "limit=abc", "offset=-1", "offset=1.5"] {
        let bad = get(&fx.router, &format!("/api/attachments?{query}")).await;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{query}");
    }
    // JS Number('') is 0, so an empty offset is the valid offset 0.
    let empty_offset = get(&fx.router, "/api/attachments?offset=").await;
    assert_eq!(empty_offset.status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// Markdown route: the envelope cases not already in import_api
// ---------------------------------------------------------------------------

#[tokio::test]
async fn markdown_route_envelope_and_refusals() {
    let fx = make_fixture();

    // CSV goes through the bounded table converter.
    let (csv_id, _) = upload(&fx.router, "table.csv", "text/csv", b"a,b\n1,2\n").await;
    let res = get(&fx.router, &format!("/api/attachments/{csv_id}/markdown")).await;
    assert_eq!(res.status, StatusCode::OK, "{:?}", res.json());
    assert_eq!(res.header("content-type"), Some("application/json"));
    let body = res.json();
    assert_eq!(body["markdown"], json!("| a | b |\n| --- | --- |\n| 1 | 2 |"));
    assert_eq!(body["truncated"], json!(false));
    assert_eq!(body["images"], json!([]));
    assert_eq!(body["warnings"], json!([]));

    // Text past the shared cap is sliced, with the truncation flag set.
    let long = "x".repeat(100_001);
    let (long_id, _) = upload(&fx.router, "long.txt", "text/plain", long.as_bytes()).await;
    let res = get(&fx.router, &format!("/api/attachments/{long_id}/markdown")).await;
    let body = res.json();
    assert_eq!(body["truncated"], json!(true));
    assert_eq!(body["markdown"].as_str().map(|m| m.chars().count()), Some(100_000));

    // Stored bytes gone: an explicit 422, not a crash or an empty document.
    let (probe_id, _) = upload(&fx.router, "probe.txt", "text/plain", b"probe").await;
    let probe_id_for_update = probe_id.clone();
    fx.worker
        .submit(move |conn| {
            conn.execute(
                "UPDATE attachments SET data = NULL WHERE id = ?",
                rusqlite::params![probe_id_for_update],
            )?;
            Ok(())
        })
        .await
        .expect("clear bytes");
    let res = get(&fx.router, &format!("/api/attachments/{probe_id}/markdown")).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(res.json()["code"], json!("bytes_unavailable"));

    // A trashed attachment is not readable.
    let (trashed_id, _) = upload(&fx.router, "gone.txt", "text/plain", b"gone").await;
    let trashed = delete(&fx.router, &format!("/api/attachments/{trashed_id}")).await;
    assert_eq!(trashed.status, StatusCode::OK);
    let res = get(&fx.router, &format!("/api/attachments/{trashed_id}/markdown")).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.json(), json!({"error": "Not found"}));

    // A container that detects but cannot be parsed answers Bun's conversion
    // refusal (one code and message, not the ingest vocabulary). Seeded as a
    // stored row because the upload route itself would refuse these bytes.
    let broken_docx = zip_with_entries(&[
        (
            "[Content_Types].xml",
            b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>".to_vec(),
        ),
        (
            "_rels/.rels",
            b"<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>".to_vec(),
        ),
        ("word/document.xml", b"<w:document><w:body><not-closed".to_vec()),
    ]);
    let broken_id = uuid::Uuid::new_v4().to_string();
    let broken_id_for_insert = broken_id.clone();
    let broken_size = broken_docx.len() as i64;
    fx.worker
        .submit(move |conn| {
            rtwiki_lib::features::attachments::repo::insert_attachment_core(
                conn,
                &rtwiki_lib::features::attachments::repo::NewAttachment {
                    id: broken_id_for_insert,
                    mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .to_string(),
                    byte_size: broken_size,
                    kind: "document".to_string(),
                    extracted_text: Some("broken".to_string()),
                    original_name: Some("broken.docx".to_string()),
                    checksum: Some("broken".to_string()),
                    data: Some(broken_docx.into()),
                    deleted_at: None,
                },
            )
            .map_err(|err| rtwiki_lib::core::error::CoreError::Config(err.to_string()))?;
            Ok(())
        })
        .await
        .expect("seed broken document");
    let res = get(&fx.router, &format!("/api/attachments/{broken_id}/markdown")).await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", res.json());
    assert_eq!(res.json()["code"], json!("conversion_failed"));
    assert_eq!(
        res.json()["error"],
        json!("This document could not be converted into editable content.")
    );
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

// ---------------------------------------------------------------------------
// AI manifest: generated from the OpenAPI tags, full capture
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_manifest_is_generated_from_tags_full_capture() {
    let fx = make_fixture();
    enable_ai_tools(&fx.worker).await;

    let spec = get(&fx.router, "/openapi.json").await;
    assert_eq!(spec.status, StatusCode::OK);
    // Repeated reads are byte-identical (Bun caches one generated document).
    let spec_again = get(&fx.router, "/openapi.json").await;
    assert_eq!(spec.body, spec_again.body);
    let spec = spec.json();
    let paths = spec["paths"].as_object().expect("paths");
    assert_eq!(paths.len(), 26, "full capture path count");

    // Every operation carrying the ai-safe tag, in spec order.
    let mut expected: Vec<(String, String)> = Vec::new();
    for (path, item) in paths {
        for (method, operation) in item.as_object().expect("path item") {
            if operation["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag == "ai-safe"))
            {
                expected.push((method.to_uppercase(), path.clone()));
            }
        }
    }
    assert_eq!(expected.len(), 31, "full capture ai-safe operation count");

    let tools = get(&fx.router, "/api/ai/tools").await;
    assert_eq!(tools.status, StatusCode::OK);
    let tools = tools.json();
    assert_eq!(tools["enabled"], json!(true));
    let tools = tools["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), expected.len(), "manifest must equal the tag set");

    // Set equality in both directions: nothing untagged is exposed, nothing
    // tagged is missing. Names come from the spec's operationIds.
    for (method, path) in &expected {
        let tool = tools
            .iter()
            .find(|tool| {
                tool["method"].as_str() == Some(method.as_str())
                    && tool["path"].as_str() == Some(path.as_str())
            })
            .unwrap_or_else(|| panic!("missing tool for {method} {path}: {tools:?}"));
        if let Some(operation_id) = spec["paths"][path][method.to_lowercase()]["operationId"].as_str()
        {
            assert_eq!(
                tool["name"], json!(operation_id),
                "tool name must be the spec operationId for {method} {path}"
            );
        }
    }
    for tool in tools {
        let method = tool["method"].as_str().expect("method");
        let path = tool["path"].as_str().expect("path");
        assert!(
            expected
                .iter()
                .any(|(m, p)| m == method && p == path),
            "untagged operation exposed as a tool: {method} {path}"
        );
    }

    // The AI surface never exposes a destructive, irreversible or recovery
    // operation (Bun's openapi-ai-tools policy), and only GET reads outside
    // the two POST upload tools.
    let tool_paths: Vec<&str> = tools
        .iter()
        .map(|tool| tool["path"].as_str().expect("path"))
        .collect();
    for fragment in ["/permanent", "/backup", "/shutdown", "/presets/apply", "/trash", "/revisions", "/view"] {
        assert!(
            !tool_paths.iter().any(|path| path.contains(fragment)),
            "{fragment} must never be an AI tool: {tool_paths:?}"
        );
    }
    assert!(
        !tools.iter().any(|tool| tool["method"] == json!("PUT")),
        "settings writes are PUT and stay out of the manifest"
    );
    assert!(
        !tools.iter().any(|tool| {
            let path = tool["path"].as_str().unwrap_or("");
            path.contains("/attachments/") && path.contains("/restore")
        }),
        "attachment restore is a recovery surface, not an AI tool"
    );
    // Only the GET reads on /api/schedule are tools; every schedule write
    // (entries, reminders, presets) stays out of the manifest.
    assert!(
        !tools
            .iter()
            .any(|tool| tool["path"].as_str().is_some_and(|path| path.contains("/api/schedule"))
                && tool["method"] != json!("GET")),
        "schedule writes must never be AI tools"
    );

    // Both upload tools advertise the multipart file contract, and the import
    // tool additionally advertises its optional text fields.
    for path in ["/api/attachments", "/api/import"] {
        let tool = tools
            .iter()
            .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!(path))
            .unwrap_or_else(|| panic!("upload tool for {path}"));
        let media = &tool["requestBody"]["content"]["multipart/form-data"]["schema"];
        assert_eq!(media["type"], json!("object"), "{path}");
        assert_eq!(media["properties"]["file"]["type"], json!("string"), "{path}");
        assert_eq!(media["properties"]["file"]["format"], json!("binary"), "{path}");
        assert!(
            media["required"]
                .as_array()
                .is_some_and(|required| required.contains(&json!("file"))),
            "{path}"
        );
    }
    let import_tool = tools
        .iter()
        .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!("/api/import"))
        .expect("import tool");
    let import_props =
        &import_tool["requestBody"]["content"]["multipart/form-data"]["schema"]["properties"];
    assert_eq!(import_props["title"]["type"], json!("string"));
    assert_eq!(import_props["parentId"]["format"], json!("uuid"));
    assert_eq!(import_props["source"]["type"], json!("string"));
    let attachment_tool = tools
        .iter()
        .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!("/api/attachments"))
        .expect("attachment tool");
    let attachment_props = attachment_tool["requestBody"]["content"]["multipart/form-data"]
        ["schema"]["properties"]
        .as_object()
        .expect("properties");
    assert_eq!(
        attachment_props.keys().map(String::as_str).collect::<Vec<_>>(),
        ["file"],
        "the attachment tool keeps the file-only contract"
    );
}

// ---------------------------------------------------------------------------
// The shared error-code vocabulary
// ---------------------------------------------------------------------------

#[test]
fn import_error_codes_cover_the_shared_tuple() {
    // `src/shared/schemas/import.ts` ImportErrorCode, in its declared order.
    const SHARED: [&str; 18] = [
        "wrong_media_type",
        "too_large",
        "forbidden",
        "no_file",
        "empty",
        "unsupported_source",
        "invalid_field",
        "text_too_long",
        "unsupported_type",
        "svg_not_supported",
        "too_many_pixels",
        "extract_failed",
        "legacy_office",
        "password_protected",
        "conversion_failed",
        "parent_not_found",
        "version_conflict",
        "internal",
    ];
    // The ingest-owned reasons (the other four are emitted by the route
    // envelope or the app guard, and are asserted by the refusal matrix).
    let reasons = [
        IngestRejectionReason::NoFile,
        IngestRejectionReason::Empty,
        IngestRejectionReason::UnsupportedType,
        IngestRejectionReason::SvgNotSupported,
        IngestRejectionReason::TooManyPixels,
        IngestRejectionReason::ExtractFailed,
        IngestRejectionReason::LegacyOffice,
        IngestRejectionReason::PasswordProtected,
        IngestRejectionReason::UnsupportedSource,
        IngestRejectionReason::InvalidField,
        IngestRejectionReason::TextTooLong,
        IngestRejectionReason::ConversionFailed,
        IngestRejectionReason::ParentNotFound,
        IngestRejectionReason::VersionConflict,
    ];
    for reason in reasons {
        assert!(
            SHARED.contains(&reason.import_error_code()),
            "{} is not in the shared tuple",
            reason.import_error_code()
        );
    }
    // The route-only codes are the remainder of the tuple.
    for code in ["wrong_media_type", "too_large", "forbidden", "internal"] {
        assert!(SHARED.contains(&code));
    }
}

// ---------------------------------------------------------------------------
// File Note revision: retained-revision protection
// ---------------------------------------------------------------------------

#[tokio::test]
async fn file_note_revision_protects_the_old_bytes_through_its_revision() {
    let fx = make_fixture();
    let res = post_multipart(
        &fx.router,
        "/api/import",
        &[
            file_part("file", "first.txt", "text/plain", b"first words"),
            text_part("intent", "file-note"),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{:?}", res.json());
    let body = res.json();
    let page_id = body["page"]["id"].as_str().expect("id").to_string();
    let version = body["page"]["version"].as_i64().expect("version");
    let old_url = body["page"]["content"]
        .as_str()
        .and_then(|content| serde_json::from_str::<Value>(content).ok())
        .and_then(|content| content["attachmentUrl"].as_str().map(str::to_string))
        .expect("old attachment url");

    let revisions_before = scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await;
    let operations_before = scalar(&fx.worker, "SELECT count(*) FROM operation_log").await;
    let replaced = post_multipart(
        &fx.router,
        "/api/import/file-note-revision",
        &[
            file_part("file", "second.txt", "text/plain", b"second words"),
            text_part("pageId", page_id.clone()),
            text_part("expectedVersion", version.to_string()),
            text_part("displayName", "second.txt"),
            text_part("detectedFormat", "text/plain"),
        ],
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{:?}", replaced.json());
    assert_eq!(
        scalar(&fx.worker, "SELECT count(*) FROM page_revisions").await,
        revisions_before + 1
    );
    assert_eq!(
        scalar(&fx.worker, "SELECT count(*) FROM operation_log").await,
        operations_before + 1
    );

    // The before_update revision still holds the old canonical URL, so the
    // retention sweep must keep the bytes a restore would need.
    let old_id = old_url.rsplit('/').next().expect("id").to_string();
    let revision_content: String = fx
        .worker
        .submit(move |conn| {
            Ok(conn.query_row(
                "SELECT content FROM page_revisions WHERE page_id = ? ORDER BY rowid DESC LIMIT 1",
                rusqlite::params![page_id],
                |row| row.get::<_, String>(0),
            )?)
        })
        .await
        .expect("revision content");
    assert!(revision_content.contains(&old_url));
    let referenced = fx
        .worker
        .submit(move |conn| {
            let mut stmt = conn.prepare("SELECT content, search_content FROM page_revisions")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            })?;
            let mut found = false;
            for row in rows {
                let (content, search) = row?;
                for value in [content, search].into_iter().flatten() {
                    if value.contains(&old_id) {
                        found = true;
                    }
                }
            }
            Ok(found)
        })
        .await
        .expect("retained revision scan");
    assert!(referenced, "the old attachment id survives in a retained revision");
}
