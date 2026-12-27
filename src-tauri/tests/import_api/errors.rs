use super::*;

/// A DB failure during the import commit is Bun's 500 body with the typed
/// detail in the server log, never in the body.
#[tokio::test]
async fn import_commit_failures_log_the_detail_and_keep_the_public_body() {
  let fx = make_fixture();
  // Preparation (detection/conversion) needs no database; the commit does.
  fx.worker.begin_shutdown();

  let res = post_multipart(
    &fx.router,
    "/api/import",
    &[file_part("file", "note.md", "text/markdown", b"# Note")],
  )
  .await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    res.json(),
    json!({"error": "The import could not be completed.", "code": "internal"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|import request failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"import_request_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {}",
    events[0]
  );
}

/// The same for the confirm path, which commits a whole preview.
#[tokio::test]
async fn confirm_commit_failures_log_the_detail_and_keep_the_public_body() {
  let fx = make_fixture();
  let preview = post_multipart(
    &fx.router,
    "/api/import/preview",
    &[file_part("file", "one.md", "text/markdown", b"# One")],
  )
  .await;
  assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.json());
  let preview_id = last_preview_id(&preview).await;

  fx.worker.begin_shutdown();
  let confirm = post_json(
    &fx.router,
    "/api/import/confirm",
    json!({"previewId": preview_id}),
  )
  .await;
  assert_eq!(confirm.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    confirm.json(),
    json!({"error": "The import could not be completed.", "code": "internal"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].contains("event=\"import_request_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "{}",
    events[0]
  );
}

/// And for the File Note revision handler.
#[tokio::test]
async fn file_note_revision_failures_log_the_detail_and_keep_the_public_body() {
  let fx = make_fixture();
  fx.worker.begin_shutdown();

  let res = post_multipart(
    &fx.router,
    "/api/import/file-note-revision",
    &[
      file_part("file", "second.txt", "text/plain", b"second words"),
      text_part("pageId", MISSING_UUID),
      text_part("expectedVersion", "1"),
      text_part("displayName", "second.txt"),
      text_part("detectedFormat", "text/plain"),
    ],
  )
  .await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    res.json(),
    json!({"error": "The revision could not be completed.", "code": "internal"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|import request failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"import_revision_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {}",
    events[0]
  );
}

/// The attachment upload's commit failure is logged with the underlying
/// detail while its public body stays "Could not store the file".
#[tokio::test]
async fn upload_commit_failures_log_the_detail_and_keep_the_public_body() {
  let fx = make_fixture();
  fx.worker.begin_shutdown();

  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "note.txt", "text/plain", b"hello")],
  )
  .await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    res.json(),
    json!({"error": "Could not store the file", "code": "internal_error"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].starts_with("error|attachment request failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"attachment_commit_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("database worker is shut down"),
    "the typed detail is kept for the log: {}",
    events[0]
  );
}

/// An unparseable multipart body (a multipart media type with no boundary)
/// is Bun's generic 500, logged with its event.
#[tokio::test]
async fn upload_malformed_multipart_logs_and_answers_the_generic_500() {
  let fx = make_fixture();

  let res = common::send(
    &fx.router,
    Method::POST,
    "/api/attachments",
    Some("multipart/form-data"),
    b"not a parseable multipart body".to_vec(),
  )
  .await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    res.json(),
    json!({"error": "Internal server error", "code": "internal_error"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].contains("event=\"attachment_multipart_malformed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("detail=\"the multipart body could not be parsed\""),
    "{}",
    events[0]
  );
}

/// A committed attachment that is no longer readable as living is an
/// invariant breach: still "Could not store the file", but now logged with
/// the id. A trigger soft-deletes the row right after the commit's insert,
/// which is the deterministic stand-in for the race the check defends.
#[tokio::test]
async fn upload_readback_miss_logs_the_invariant_and_keeps_the_public_body() {
  let fx = make_fixture();
  fx.worker
    .submit(|conn| {
      conn.execute_batch(
        "CREATE TRIGGER hide_new_attachment AFTER INSERT ON attachments
         BEGIN
           UPDATE attachments SET deleted_at = '2026-12-19T00:00:00.000Z'
           WHERE id = NEW.id;
         END;",
      )?;
      Ok(())
    })
    .await
    .expect("hide trigger");

  let res = post_multipart(
    &fx.router,
    "/api/attachments",
    &[file_part("file", "note.txt", "text/plain", b"hello")],
  )
  .await;
  assert_eq!(res.status, StatusCode::INTERNAL_SERVER_ERROR);
  assert_eq!(
    res.json(),
    json!({"error": "Could not store the file", "code": "internal_error"})
  );

  let events = fx.logger.events();
  assert_eq!(events.len(), 1, "one logged failure: {events:?}");
  assert!(
    events[0].contains("event=\"attachment_readback_missing\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("is not readable as living"),
    "{}",
    events[0]
  );
}
