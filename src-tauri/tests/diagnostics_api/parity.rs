use super::*;

fn load_parity_fixture() -> Value {
  let raw = include_str!("../fixtures/diagnostics-parity.json");
  serde_json::from_str(raw).expect("diagnostics parity fixture must be valid JSON")
}

#[tokio::test]
async fn client_errors_route_matches_zod_parity_vectors() {
  let fx = make_fixture();
  let fixture = load_parity_fixture();
  let vectors = fixture["clientErrorVectors"]
    .as_array()
    .expect("clientErrorVectors array");

  for vector in vectors {
    let name = vector["name"].as_str().expect("vector name");
    let expect_accept = vector["accept"].as_bool().expect("vector accept");
    let res = post_json(&fx.router, "/api/client-errors", &vector["payload"]).await;
    if expect_accept {
      assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
      assert_eq!(json_body(&res)["ok"], json!(true), "{name}");
    } else {
      assert_eq!(res.status, StatusCode::BAD_REQUEST, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"error": "Invalid report", "code": "invalid_request"}),
        "{name}"
      );
    }
  }
}

#[tokio::test]
async fn debug_events_route_matches_zod_parity_vectors() {
  let fx = make_fixture();
  let fixture = load_parity_fixture();
  let vectors = fixture["debugEventBatchVectors"]
    .as_array()
    .expect("debugEventBatchVectors array");

  for vector in vectors {
    let name = vector["name"].as_str().expect("vector name");
    let expect_accept = vector["accept"].as_bool().expect("vector accept");
    let res = post_json(&fx.router, "/api/client-debug-events", &vector["payload"]).await;
    if expect_accept {
      assert_eq!(res.status, StatusCode::OK, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"ok": true, "accepted": 1}),
        "{name}"
      );
    } else {
      assert_eq!(res.status, StatusCode::BAD_REQUEST, "{name}: {}", res.body);
      assert_eq!(
        json_body(&res),
        json!({"error": "Invalid batch", "code": "invalid_request"}),
        "{name}"
      );
    }
  }
}
