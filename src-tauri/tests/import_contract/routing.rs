use super::*;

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
