use super::*;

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
