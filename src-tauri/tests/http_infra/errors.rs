use super::*;

#[tokio::test]
async fn core_error_mapping_never_leaks() {
  use axum::response::IntoResponse;
  let response = rtwiki_lib::core::error::CoreError::WorkerShutdown.into_response();
  assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
  let bytes = axum::body::to_bytes(response.into_body(), 4096)
    .await
    .expect("collect");
  assert_eq!(
    serde_json::from_slice::<Value>(&bytes).unwrap(),
    json!({"error": "Internal server error", "code": "internal_error"})
  );
}
