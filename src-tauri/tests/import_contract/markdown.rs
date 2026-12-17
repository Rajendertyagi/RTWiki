use super::*;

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
