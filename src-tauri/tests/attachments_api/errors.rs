use super::*;

/// Every attachment route answers Bun's generic 500 when the worker fails,
/// and the typed detail goes to the injected logger instead of the body.
#[tokio::test]
async fn database_failures_log_the_detail_and_answer_the_generic_500() {
  let fx = make_fixture();
  // No further DB jobs are accepted: every handler that touches the worker
  // now gets a typed AttachmentError::Database(WorkerShutdown).
  fx.worker.begin_shutdown();

  // One route per converted file: the living list (read.rs), the trash list
  // (trash.rs) and Markdown conversion (markdown.rs).
  for path in [
    "/api/attachments".to_string(),
    "/api/attachments/trash".to_string(),
    "/api/attachments/00000000-0000-4000-8000-000000000000/markdown".to_string(),
  ] {
    let res = get(&fx.router, &path).await;
    assert_eq!(
      res.status,
      StatusCode::INTERNAL_SERVER_ERROR,
      "{path}: {:?}",
      String::from_utf8_lossy(&res.body)
    );
    assert_eq!(
      json_body(&res),
      json!({"error": "Internal server error", "code": "internal_error"}),
      "{path}"
    );
    let body = String::from_utf8_lossy(&res.body);
    assert!(
      !body.contains("database worker") && !body.contains("sqlite"),
      "the detail never reaches the client: {body}"
    );
  }

  let events = fx.logger.events();
  assert_eq!(events.len(), 3, "one event per failed route: {events:?}");
  for event in &events {
    assert!(
      event.starts_with("error|attachment request failed|"),
      "{event}"
    );
    assert!(
      event.contains("event=\"attachment_request_failed\""),
      "{event}"
    );
    assert!(
      event.contains("database worker is shut down"),
      "the typed detail is kept for the log: {event}"
    );
  }
}
