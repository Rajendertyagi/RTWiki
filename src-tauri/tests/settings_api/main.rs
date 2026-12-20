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

#[path = "../common/mod.rs"]
mod common;

mod ai_tools;
mod appearance;
mod backup;
mod desktop;
mod errors;
mod manifest;
mod merge;
mod server;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::state::{AppState, DesktopSettingsObserver};
use rtwiki_lib::features::settings::repo::{DesktopSettings, SettingsError};
use rtwiki_lib::features::settings::service as settings_service;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "http://127.0.0.1:8080";
const HOST: &str = "127.0.0.1:8080";
const PORT_MESSAGE: &str = "Port must be an integer between 1024 and 65535";

/// Desktop-settings values the shell observer received, in order: the
/// harness's stand-in for the desktop close-behaviour cache.
#[derive(Clone, Default)]
struct ObservedDesktopSettings {
  values: Arc<Mutex<Vec<(String, bool)>>>,
}

impl ObservedDesktopSettings {
  fn push(&self, settings: &DesktopSettings) {
    self.values.lock().expect("observed lock").push((
      settings.close_behavior.clone(),
      settings.remember_close_choice,
    ));
  }

  fn values(&self) -> Vec<(String, bool)> {
    self.values.lock().expect("observed lock").clone()
  }
}

struct Fixture {
  _temp: common::TempDir,
  worker: Arc<DbWorker>,
  logger: common::CapturingLogger,
  observed: ObservedDesktopSettings,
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
  std::fs::write(
    themes_dir.join("mono-zinc.json"),
    r#"{"colorScheme":"dark"}"#,
  )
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
  // The DB worker keeps the console logger: its startup/migration lines are
  // not route events. AppState's logger is captured so a 500 test can assert
  // the typed detail reached the server log.
  let logger = common::CapturingLogger::default();
  // The shell observer the desktop close-behaviour cache installs in
  // production: here it records what it was notified with.
  let observed = ObservedDesktopSettings::default();
  let observed_by_observer = observed.clone();
  let observer: DesktopSettingsObserver =
    Arc::new(move |settings| observed_by_observer.push(settings));
  let state = Arc::new(
    AppState::new(config, web_dir, worker.clone(), logger.shared())
      .with_desktop_settings_observer(Some(observer)),
  );
  let router = build_router(state.clone()).expect("build router");
  Fixture {
    _temp: temp,
    worker,
    logger,
    observed,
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
  let bytes = timeout(
    TIMEOUT,
    axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024),
  )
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
      Ok(
        conn
          .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get::<_, String>(0),
          )
          .ok(),
      )
    })
    .await
    .expect("read setting")
}
