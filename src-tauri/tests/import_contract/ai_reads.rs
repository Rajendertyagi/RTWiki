use super::*;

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
