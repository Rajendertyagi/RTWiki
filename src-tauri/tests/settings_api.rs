//! Phase 5 Round A settings-route tests: oneshot against
//! `build_router` with a temp DB (full migration chain via the real
//! `DbWorker`). Mirrors the Bun suites
//! `tests/{server-settings,settings-e2e}.test.ts` at the route layer
//! plus the appearance/ai-tools route behaviour in
//! `src/server/routes/settings.ts`: statuses, success bodies, Bun's
//! exact validation messages and merge semantics, reset-on-read for
//! corrupt stored values, and the 4 KiB body ceiling. OpenAPI/
//! manifest parity compares against the committed Phase 0 capture
//! slices in `tests/fixtures/`. No listener is bound.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::settings::repo::SettingsError;
use rtwiki_lib::features::settings::service as settings_service;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const PORT_MESSAGE: &str = "Port must be an integer between 1024 and 65535";

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
  _state: Arc<AppState>,
  router: axum::Router,
}

fn make_fixture() -> Fixture {
  let temp = common::TempDir::new();
  let web_dir = temp.join("web");
  let themes_dir = web_dir.join("themes");
  std::fs::create_dir_all(&themes_dir).expect("themes dir");
  std::fs::write(
    web_dir.join("index.html"),
    "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
  )
  .expect("index");
  // One declared name, one filename-derived fallback, one plain.
  std::fs::write(themes_dir.join("default.json"), r#"{"name":"Default"}"#).expect("default theme");
  std::fs::write(themes_dir.join("mono-zinc.json"), r#"{"colorScheme":"dark"}"#)
    .expect("mono-zinc theme");
  std::fs::write(
    themes_dir.join("classic-indigo.json"),
    r#"{"name":"Classic Indigo"}"#,
  )
  .expect("classic-indigo theme");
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
  let state = Arc::new(AppState::new(
    config,
    web_dir,
    worker.clone(),
    common::test_logger(),
  ));
  let router = build_router(state.clone());
  Fixture {
    _temp: temp,
    worker,
    _state: state,
    router,
  }
}

struct Response {
  status: StatusCode,
  body: String,
}

async fn send(
  router: &axum::Router,
  method: Method,
  uri: &str,
  content_type: Option<&str>,
  body: &str,
  origin: Option<&str>,
) -> Response {
  let mut builder = Request::builder().method(method).uri(uri);
  builder = builder.header("host", HOST);
  if let Some(ct) = content_type {
    builder = builder.header(header::CONTENT_TYPE, ct);
  }
  if let Some(origin) = origin {
    builder = builder.header(header::ORIGIN, origin);
  }
  let request = builder
    .body(Body::from(body.to_string()))
    .expect("build request");
  let response = timeout(TIMEOUT, router.clone().oneshot(request))
    .await
    .expect("oneshot must not time out")
    .expect("oneshot must succeed");
  let status = response.status();
  let bytes = timeout(TIMEOUT, axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024))
    .await
    .expect("collect must not time out")
    .expect("collect body");
  Response {
    status,
    body: String::from_utf8_lossy(&bytes).into_owned(),
  }
}

fn url(path: &str) -> String {
  format!("{ORIGIN}{path}")
}

async fn get(router: &axum::Router, path: &str) -> Response {
  send(router, Method::GET, &url(path), None, "", None).await
}

async fn put_json(router: &axum::Router, path: &str, body: &Value) -> Response {
  send(
    router,
    Method::PUT,
    &url(path),
    Some("application/json"),
    &body.to_string(),
    None,
  )
  .await
}

fn json_body(response: &Response) -> Value {
  serde_json::from_str(&response.body)
    .unwrap_or_else(|err| panic!("body must be JSON: {err}; body: {}", response.body))
}

async fn seed_setting(worker: &DbWorker, key: &str, value: &str) {
  let key = key.to_string();
  let value = value.to_string();
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
      )?;
      Ok(())
    })
    .await
    .expect("seed setting");
}

async fn stored_setting(worker: &DbWorker, key: &str) -> Option<String> {
  let key = key.to_string();
  worker
    .submit(move |conn| {
      Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", rusqlite::params![key], |row| {
          row.get::<_, String>(0)
        })
        .ok())
    })
    .await
    .expect("read setting")
}

// ---------------------------------------------------------------------------
// Server port
// ---------------------------------------------------------------------------

#[tokio::test]
async fn server_port_defaults_round_trip_and_restart_flag() {
  let fx = make_fixture();
  // Fresh DB: migration 012 seeds server.port=8080.
  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"port": 8080, "configuredPort": 8080, "defaultPort": 8080, "restartRequired": false})
  );

  let res = put_json(&fx.router, "/api/settings/server", &json!({"port": 8090})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"port": 8090, "restartRequired": true}));
  assert_eq!(stored_setting(&fx.worker, "server.port").await.as_deref(), Some("8090"));

  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(json_body(&res)["configuredPort"], json!(8090));
  assert_eq!(json_body(&res)["port"], json!(8080), "the running port is unchanged");

  // Writing the running port reports no restart needed.
  let res = put_json(&fx.router, "/api/settings/server", &json!({"port": 8080})).await;
  assert_eq!(json_body(&res), json!({"port": 8080, "restartRequired": false}));
}

#[tokio::test]
async fn server_port_validation_and_body_reader() {
  let fx = make_fixture();
  for body in [
    json!({"port": 80}),
    json!({"port": 0}),
    json!({"port": 1023}),
    json!({"port": 65536}),
    json!({"port": 8080.5}),
    json!({"port": "8090"}),
    json!({"port": null}),
    json!({}),
  ] {
    let res = put_json(&fx.router, "/api/settings/server", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": PORT_MESSAGE}), "{body}");
  }
  // Boundary values pass.
  for port in [1024, 65535] {
    let res = put_json(&fx.router, "/api/settings/server", &json!({"port": port})).await;
    assert_eq!(res.status, StatusCode::OK, "{port}: {}", res.body);
  }
  // Nothing invalid was stored along the way (last valid write wins).
  assert_eq!(stored_setting(&fx.worker, "server.port").await.as_deref(), Some("65535"));

  // Non-object bodies answer Bun's Invalid JSON.
  for raw in ["null", "[]", "\"x\"", "5"] {
    let res = send(
      &fx.router,
      Method::PUT,
      &url("/api/settings/server"),
      Some("application/json"),
      raw,
      None,
    )
    .await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}), "{raw}");
  }

  // Malformed JSON and wrong media type come from the shared reader.
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    "{not-json",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::BAD_REQUEST);
  assert_eq!(json_body(&res), json!({"error": "Invalid JSON"}));
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("text/plain"),
    "{\"port\":8090}",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
  assert_eq!(
    json_body(&res),
    json!({"error": "Content-Type must be application/json"})
  );

  // The settings family's private 4 KiB ceiling: over refuses 413
  // before parsing; exactly at the ceiling parses (and then fails
  // port validation, proving the body was read).
  let oversized = format!("{{\"port\":8090,\"pad\":\"{}\"}}", "x".repeat(4096));
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    &oversized,
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Request body too large"}));

  // Cross-origin writes are refused by the app guard (403 with code).
  let res = send(
    &fx.router,
    Method::PUT,
    &url("/api/settings/server"),
    Some("application/json"),
    "{\"port\":8091}",
    Some("http://evil.example"),
  )
  .await;
  assert_eq!(res.status, StatusCode::FORBIDDEN);
  assert_eq!(json_body(&res), json!({"error": "Forbidden", "code": "forbidden"}));
  assert_eq!(stored_setting(&fx.worker, "server.port").await.as_deref(), Some("65535"));
}

// ---------------------------------------------------------------------------
// Desktop (close behaviour) — the shell-consumed keys
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_defaults_merge_and_validation() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(res.status, StatusCode::OK);
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "ask", "rememberCloseChoice": false})
  );

  // Partial updates merge with the stored values.
  let res = put_json(&fx.router, "/api/settings/desktop", &json!({"closeBehavior": "quit"})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": false})
  );
  let res = put_json(
    &fx.router,
    "/api/settings/desktop",
    &json!({"rememberCloseChoice": true}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": true})
  );
  // The shell reads these exact stored JSON scalars.
  assert_eq!(
    stored_setting(&fx.worker, "desktop.closeBehavior").await.as_deref(),
    Some("\"quit\"")
  );
  assert_eq!(
    stored_setting(&fx.worker, "desktop.rememberCloseChoice").await.as_deref(),
    Some("true")
  );

  for (body, message) in [
    (json!({"closeBehavior": "tray"}), "closeBehavior must be one of: ask, minimize, quit"),
    (json!({"closeBehavior": null}), "closeBehavior must be one of: ask, minimize, quit"),
    (json!({"closeBehavior": 5}), "closeBehavior must be one of: ask, minimize, quit"),
    (json!({"rememberCloseChoice": "yes"}), "rememberCloseChoice must be a boolean"),
    (json!({"rememberCloseChoice": null}), "rememberCloseChoice must be a boolean"),
  ] {
    let res = put_json(&fx.router, "/api/settings/desktop", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }
  // Refusals stored nothing.
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "quit", "rememberCloseChoice": true})
  );
}

#[tokio::test]
async fn corrupt_stored_values_reset_on_read_only() {
  let fx = make_fixture();
  seed_setting(&fx.worker, "server.port", "\"nope\"").await;
  seed_setting(&fx.worker, "desktop.closeBehavior", "\"bogus\"").await;
  seed_setting(&fx.worker, "desktop.rememberCloseChoice", "\"yes\"").await;
  seed_setting(&fx.worker, "appearance.themeId", "\"Bad Theme!\"").await;
  seed_setting(&fx.worker, "appearance.colorScheme", "\"neon\"").await;
  seed_setting(&fx.worker, "ai.tools", "not json").await;

  let res = get(&fx.router, "/api/settings/server").await;
  assert_eq!(json_body(&res)["configuredPort"], json!(8080));
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "ask", "rememberCloseChoice": false})
  );
  let res = get(&fx.router, "/api/settings/appearance").await;
  let body = json_body(&res);
  assert_eq!(body["themeId"], json!("default"));
  assert_eq!(body["colorScheme"], json!("auto"));
  let res = get(&fx.router, "/api/settings/ai-tools").await;
  assert_eq!(
    json_body(&res),
    json!({
      "enabled": false,
      "groups": {"pages": true, "attachments": true, "schedule": true, "settings": true, "import": true}
    })
  );

  // Reset is in-memory only: the corrupt rows are untouched.
  assert_eq!(stored_setting(&fx.worker, "server.port").await.as_deref(), Some("\"nope\""));
  assert_eq!(
    stored_setting(&fx.worker, "desktop.closeBehavior").await.as_deref(),
    Some("\"bogus\"")
  );
}

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

#[tokio::test]
async fn appearance_listing_merge_and_validation() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/appearance").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(
    json_body(&res),
    json!({
      "themeId": "default",
      "colorScheme": "auto",
      "themes": [
        {"id": "classic-indigo", "name": "Classic Indigo"},
        {"id": "default", "name": "Default"},
        {"id": "mono-zinc", "name": "Mono Zinc"},
      ]
    })
  );

  // Partial updates merge.
  let res = put_json(
    &fx.router,
    "/api/settings/appearance",
    &json!({"colorScheme": "dark"}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"themeId": "default", "colorScheme": "dark"}));
  let res = put_json(
    &fx.router,
    "/api/settings/appearance",
    &json!({"themeId": "mono-zinc"}),
  )
  .await;
  assert_eq!(
    json_body(&res),
    json!({"themeId": "mono-zinc", "colorScheme": "dark"})
  );
  assert_eq!(
    stored_setting(&fx.worker, "appearance.themeId").await.as_deref(),
    Some("\"mono-zinc\"")
  );

  for (body, message) in [
    (json!({"themeId": "Bad Theme"}), "Invalid theme id"),
    (json!({"themeId": ""}), "Invalid theme id"),
    (json!({"themeId": null}), "Invalid theme id"),
    (json!({"themeId": 5}), "Invalid theme id"),
    (
      json!({"colorScheme": "neon"}),
      "colorScheme must be one of: auto, light, dark",
    ),
    (
      json!({"colorScheme": null}),
      "colorScheme must be one of: auto, light, dark",
    ),
    (json!({"themeId": "no-such-theme"}), "Unknown theme"),
  ] {
    let res = put_json(&fx.router, "/api/settings/appearance", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  // A saved theme whose file is gone falls back on read (the
  // available-set read), without touching the stored row.
  seed_setting(&fx.worker, "appearance.themeId", "\"ghost\"").await;
  let res = get(&fx.router, "/api/settings/appearance").await;
  assert_eq!(json_body(&res)["themeId"], json!("default"));
  assert_eq!(
    stored_setting(&fx.worker, "appearance.themeId").await.as_deref(),
    Some("\"ghost\"")
  );
}

// ---------------------------------------------------------------------------
// AI tools settings + manifest cross-check
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_tools_merge_validation_and_manifest_effect() {
  let fx = make_fixture();
  let all_true = json!({
    "pages": true, "attachments": true, "schedule": true, "settings": true, "import": true
  });
  let res = get(&fx.router, "/api/settings/ai-tools").await;
  assert_eq!(json_body(&res), json!({"enabled": false, "groups": all_true}));

  // Partial merges: enabled first, then one group.
  let res = put_json(&fx.router, "/api/settings/ai-tools", &json!({"enabled": true})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res), json!({"enabled": true, "groups": all_true}));
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"groups": {"schedule": false}}),
  )
  .await;
  let mut expected_groups = all_true.clone();
  expected_groups["schedule"] = json!(false);
  assert_eq!(json_body(&res), json!({"enabled": true, "groups": expected_groups}));

  // `enabled: null` coalesces to the stored value (Bun `??`).
  let res = put_json(&fx.router, "/api/settings/ai-tools", &json!({"enabled": null})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  assert_eq!(json_body(&res)["enabled"], json!(true));

  for (body, message) in [
    (json!({"enabled": "yes"}), "enabled must be a boolean"),
    (json!({"enabled": 1}), "enabled must be a boolean"),
    (json!({"groups": 5}), "groups must be an object"),
    (json!({"groups": null}), "groups must be an object"),
    (json!({"groups": {"bogus": true}}), "Unknown AI tool group: bogus"),
    (
      json!({"groups": {"pages": "yes"}}),
      "AI tool group pages must be a boolean",
    ),
    // Arrays pass Bun's typeof-object check; index keys then fail.
    (json!({"groups": [true]}), "Unknown AI tool group: 0"),
  ] {
    let res = put_json(&fx.router, "/api/settings/ai-tools", &body).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(json_body(&res), json!({"error": message}), "{body}");
  }

  // The Phase 4 manifest endpoint reflects the write: schedule
  // tools gone, settings + pages tools present.
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  assert_eq!(body["enabled"], json!(true));
  assert_eq!(body["groups"]["schedule"], json!(false));
  let tools = body["tools"].as_array().expect("tools");
  assert!(tools.iter().all(|tool| {
    !tool["path"].as_str().is_some_and(|p| p.starts_with("/api/schedule"))
  }));
  assert!(tools.iter().any(|tool| tool["name"] == json!("getApiSettingsServer")));
  assert!(tools.iter().any(|tool| tool["name"] == json!("getApiPages")));
}

/// The manifest is derived once at router construction but filtered by the
/// live DB settings on every request: a PUT is visible to the very next
/// GET (no restart or rebuild), and re-enabling restores the tools.
#[tokio::test]
async fn ai_tools_manifest_reflects_put_immediately_and_restores() {
  let fx = make_fixture();

  // Enabled with every group on: the full manifest is the baseline.
  let res = put_json(&fx.router, "/api/settings/ai-tools", &json!({"enabled": true})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let baseline = json_body(&res);
  assert_eq!(baseline["enabled"], json!(true));
  let baseline_tools = baseline["tools"].as_array().expect("tools").len();
  assert!(baseline_tools > 0, "there are tools to filter: {baseline}");

  // Disable one group: its tools vanish on the next GET.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"groups": {"schedule": false}}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let filtered = json_body(&res);
  assert_eq!(filtered["enabled"], json!(true));
  assert_eq!(filtered["groups"]["schedule"], json!(false));
  let tools = filtered["tools"].as_array().expect("tools");
  assert!(tools.len() < baseline_tools, "schedule tools removed: {tools:?}");
  assert!(tools
    .iter()
    .all(|tool| !tool["path"].as_str().is_some_and(|p| p.starts_with("/api/schedule"))));

  // Disable the feature: `enabled` false and no tools at all, while the
  // stored group map is still echoed.
  let res = put_json(&fx.router, "/api/settings/ai-tools", &json!({"enabled": false})).await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let disabled = json_body(&res);
  assert_eq!(disabled["enabled"], json!(false));
  assert_eq!(disabled["tools"], json!([]));
  assert_eq!(disabled["groups"]["schedule"], json!(false));

  // Re-enable and turn the group back on: the exact baseline returns.
  let res = put_json(
    &fx.router,
    "/api/settings/ai-tools",
    &json!({"enabled": true, "groups": {"schedule": true}}),
  )
  .await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let res = get(&fx.router, "/api/ai/tools").await;
  let restored = json_body(&res);
  assert_eq!(restored["enabled"], json!(true));
  assert_eq!(restored["tools"], baseline["tools"], "re-enabling restores the manifest");
}

// ---------------------------------------------------------------------------
// Backup slot settings (service level; execution is Phase 8)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn backup_slot_settings_shape_and_writes() {
  let fx = make_fixture();
  let defaults = settings_service::read_backup_settings(&fx.worker)
    .await
    .expect("read backup settings");
  assert_eq!(
    defaults.to_json(),
    json!({
      "slots": {
        "daily": {"enabled": true, "intervalHours": 24, "lastRunAt": null},
        "weekly": {"enabled": true, "intervalHours": 168, "lastRunAt": null},
        "monthly": {"enabled": true, "intervalHours": 720, "lastRunAt": null},
      }
    })
  );

  // Write round-trip through the service.
  let mut next = defaults.clone();
  next.slots[0].1.interval_hours = 12;
  next.slots[1].1.enabled = false;
  let written = settings_service::write_backup_settings(&fx.worker, next)
    .await
    .expect("write backup settings");
  assert_eq!(written.slots[0].1.interval_hours, 12);
  let reread = settings_service::read_backup_settings(&fx.worker)
    .await
    .expect("reread");
  assert_eq!(reread, written);

  // An out-of-range interval is refused and stores nothing.
  let mut bad = written.clone();
  bad.slots[2].1.interval_hours = 24 * 365 + 1;
  let err = settings_service::write_backup_settings(&fx.worker, bad)
    .await
    .expect_err("interval ceiling must refuse");
  assert!(matches!(err, SettingsError::Invalid(_)), "{err:?}");
  assert_eq!(
    settings_service::read_backup_settings(&fx.worker).await.expect("reread"),
    written
  );

  // recordBackupRun stamps only the named slot with an ISO time.
  let stamped = settings_service::record_backup_run(&fx.worker, "daily")
    .await
    .expect("stamp");
  let daily = stamped.slot("daily").expect("daily");
  assert!(daily.last_run_at.is_some(), "{daily:?}");
  assert_eq!(stamped.slot("weekly").expect("weekly").last_run_at, None);
}

// ---------------------------------------------------------------------------
// Routing edges + OpenAPI/manifest parity
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_settings_paths_and_methods_are_json_not_found() {
  let fx = make_fixture();
  let res = get(&fx.router, "/api/settings/unknown").await;
  assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  // POST /server/restart is not an endpoint (Bun parity).
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/settings/server/restart"),
    None,
    "",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
  // Wrong method on a known path falls through to notFound, not 405.
  let res = send(
    &fx.router,
    Method::POST,
    &url("/api/settings/server"),
    Some("application/json"),
    "{}",
    None,
  )
  .await;
  assert_eq!(res.status, StatusCode::NOT_FOUND);
  assert_eq!(json_body(&res), json!({"error": "Not found"}));
}

const SETTINGS_OPENAPI_FIXTURE: &str = include_str!("fixtures/phase0_settings_openapi.json");
const SETTINGS_TOOLS_FIXTURE: &str = include_str!("fixtures/phase0_settings_ai_tools.json");

#[tokio::test]
async fn openapi_settings_paths_match_phase0_capture() {
  let fx = make_fixture();
  let res = get(&fx.router, "/openapi.json").await;
  assert_eq!(res.status, StatusCode::OK);
  let spec = json_body(&res);
  let rust_paths = spec["paths"].as_object().expect("paths");

  let fixture: Value = serde_json::from_str(SETTINGS_OPENAPI_FIXTURE).expect("fixture parses");
  let bun_paths = fixture["paths"].as_object().expect("fixture paths");
  assert_eq!(bun_paths.len(), 4, "fixture covers the four settings reads");
  for (path, bun_item) in bun_paths {
    let rust_item = rust_paths
      .get(path)
      .unwrap_or_else(|| panic!("Rust spec must contain {path}: {rust_paths:?}"));
    assert_eq!(rust_item, bun_item, "operation mismatch for {path}");
    // Bun documents the GET reads only: no write operations.
    assert_eq!(rust_item.as_object().expect("operations").len(), 1, "{path}");
    assert!(rust_item.get("get").is_some(), "{path}");
  }
  // Relative order matches the capture (schedule paths sit between
  // pages and settings in the full document).
  let rust_order: Vec<&str> = rust_paths
    .keys()
    .filter(|path| bun_paths.contains_key(path.as_str()))
    .map(String::as_str)
    .collect();
  let bun_order: Vec<&str> = bun_paths.keys().map(String::as_str).collect();
  assert_eq!(rust_order, bun_order, "settings path order must match Bun capture");
}

#[tokio::test]
async fn ai_manifest_settings_group_matches_phase0_capture() {
  let fx = make_fixture();
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  assert_eq!(res.status, StatusCode::OK, "{}", res.body);
  let body = json_body(&res);
  let rust_tools: Vec<Value> = body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .filter(|tool| {
      tool["path"]
        .as_str()
        .is_some_and(|path| path.starts_with("/api/settings"))
    })
    .cloned()
    .collect();

  let fixture: Value = serde_json::from_str(SETTINGS_TOOLS_FIXTURE).expect("fixture parses");
  let bun_tools = fixture["tools"].as_array().expect("fixture tools").clone();
  assert_eq!(bun_tools.len(), 4, "ai-safe settings reads");
  // Order-sensitive: derivation follows spec path order, which
  // follows the Phase 0 capture order for this group.
  assert_eq!(rust_tools, bun_tools);

  // Settings group off: no settings tools survive.
  seed_setting(
    &fx.worker,
    "ai.tools",
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":false,"import":true}}"#,
  )
  .await;
  let res = get(&fx.router, "/api/ai/tools").await;
  let body = json_body(&res);
  assert!(body["tools"]
    .as_array()
    .expect("tools")
    .iter()
    .all(|tool| !tool["path"].as_str().is_some_and(|p| p.starts_with("/api/settings"))));
}
