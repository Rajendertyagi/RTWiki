use super::*;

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
