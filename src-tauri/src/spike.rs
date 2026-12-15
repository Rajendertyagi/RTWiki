//! Phase 1 spike: embedded Axum backend (ADR-060, plan Phase 1 tasks 1–3, 9–10).
//!
//! This is a disposable technology proof, not the production port. It starts
//! an Axum server on Tauri's async runtime (never a second Tokio runtime),
//! bound to loopback on a spike-only port (default 18080, so it can never
//! collide with the production sidecar on 8080), serves the built web assets
//! when found, and proves the OpenAPI `ai-safe` tag → tool-manifest derivation
//! with one sample route. Production routes, middleware parity (Host
//! allowlist, same-origin, body limits), DB ownership and the port-rebind
//! path are later phases — see `docs/PLAN_RUST_BACKEND_MIGRATION.md` §5.

use axum::{routing::get, Json, Router};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

/// Reserved for the production size-rotating log sink (plan §1.7): the spike
/// sends HTTP traces to stdout via `tracing-subscriber`; the file appender
/// lands with the Phase 2 logger port. Referenced here so the dependency is
/// compiled and vetted in Phase 1.
#[allow(dead_code)]
type SpikeFileAppender = tracing_appender::rolling::RollingFileAppender;

/// Environment variable overriding the spike listen port.
pub const SPIKE_PORT_ENV: &str = "RTWIKI_SPIKE_PORT";
/// Spike default port. Deliberately distinct from the production 8080 so the
/// spike can run beside the Bun sidecar without interfering with it.
pub const SPIKE_DEFAULT_PORT: u16 = 18080;

/// How long the spike-only slow handler sleeps before answering. Long enough
/// for a test to cancel the shutdown token mid-flight (Phase 1 task 8 drain
/// proof), short enough to keep the test fast.
pub const SPIKE_SLOW_DELAY_MS: u64 = 800;

/// Typed spike errors (single `thiserror` enum; the production
/// `core/error.rs` mapping to HTTP responses is a Phase 2+ concern).
#[derive(Debug, thiserror::Error)]
pub enum SpikeError {
  #[error("spike bind failed: {0}")]
  Bind(#[from] std::io::Error),
}

/// CLI flags for the shell (clap derive). Parsing is deliberately forgiving:
/// unknown arguments fall back to defaults so existing launch behaviour
/// (`--browser`, single-instance args) can never break startup.
#[derive(Parser, Debug, Default)]
#[command(name = "rtwiki", about = "RTWiki desktop shell")]
pub struct Cli {
  /// Embedded spike backend port (overrides `RTWIKI_SPIKE_PORT`).
  #[arg(long = "spike-port", help = "Embedded spike backend port (default 18080)")]
  pub spike_port: Option<u16>,
  /// Browser mode (existing shell behaviour; parsed for completeness).
  #[arg(long = "browser", help = "Browser mode")]
  pub browser: bool,
}

impl Cli {
  /// Parse process args, falling back to defaults on any error (including
  /// `--help`/`--version`, which the spike does not intercept).
  pub fn try_parse_or_default() -> Self {
    Self::try_parse().unwrap_or_default()
  }
}

/// Managed Tauri state for the spike backend: the graceful-shutdown token and
/// the bound address. Cancelled on `RunEvent::ExitRequested` / `Exit`.
pub struct SpikeState {
  pub token: CancellationToken,
  pub addr: SocketAddr,
}

/// Resolve the spike port: `--spike-port` flag, then `RTWIKI_SPIKE_PORT`,
/// then the spike default (18080).
pub fn resolve_port(cli_port: Option<u16>) -> u16 {
  if let Some(port) = cli_port {
    return port;
  }
  if let Ok(raw) = std::env::var(SPIKE_PORT_ENV) {
    if let Ok(port) = raw.trim().parse::<u16>() {
      if port != 0 {
        return port;
      }
    }
  }
  SPIKE_DEFAULT_PORT
}

/// Bind a loopback listener, logging (never panicking) on failure. Extracted
/// from `start` so integration tests can prove the port-collision path
/// returns `SpikeError::Bind` instead of panicking (plan Phase 1 task 6).
pub async fn bind_listener(addr: SocketAddr) -> Result<TcpListener, SpikeError> {
  TcpListener::bind(addr).await.map_err(|err| {
    let spike_err = SpikeError::Bind(err);
    log::error!("{spike_err} (addr {addr}); spike backend not started");
    spike_err
  })
}

/// Serve `router` on `listener` until `token` is cancelled (graceful
/// shutdown). Extracted from `start` so integration tests can prove the
/// in-process rebind mechanism: cancel, await, bind a new listener, serve
/// again (plan §2.3, Phase 1 task 6).
pub async fn serve_on(
  listener: TcpListener,
  router: Router,
  token: CancellationToken,
) -> Result<(), std::io::Error> {
  axum::serve(listener, router)
    .with_graceful_shutdown(async move {
      token.cancelled().await;
    })
    .await
}

/// Start the embedded backend from the Tauri `setup` closure. The listener is
/// bound inside the spawned task on Tauri's async runtime; a bind failure
/// (e.g. port collision) is logged clearly and never panics the shell.
pub fn start(app: AppHandle, exe_dir: &Path, cli_port: Option<u16>) {
  let port = resolve_port(cli_port);
  let addr = SocketAddr::from(([127, 0, 0, 1], port));
  let token = CancellationToken::new();
  app.manage(SpikeState {
    token: token.clone(),
    addr,
  });

  let web_dir = resolve_web_dir(exe_dir);
  match &web_dir {
    Some(dir) => log::info!("Spike static dir: {}", dir.display()),
    None => log::warn!("Spike static dir not found; serving API only"),
  }
  let router = build_router(web_dir);

  tauri::async_runtime::spawn(async move {
    match bind_listener(addr).await {
      Ok(listener) => {
        log::info!("Spike backend listening on http://{addr}");
        match serve_on(listener, router, token).await {
          Ok(()) => log::info!("Spike backend stopped"),
          Err(err) => log::error!("Spike backend serve error: {err}"),
        }
      }
      // Already logged by `bind_listener`; never panic the shell.
      Err(_) => {}
    }
  });
}

/// Cancel the spike shutdown token (idempotent). Called on app exit.
pub fn shutdown(app: &AppHandle) {
  if let Some(state) = app.try_state::<SpikeState>() {
    log::info!("Spike backend shutdown requested ({})", state.addr);
    state.token.cancel();
  }
}

/// Executable-relative web dir for the spike: `web/` beside the executable
/// (packaged layout), falling back to the repo `build/web` (dev layout).
fn resolve_web_dir(exe_dir: &Path) -> Option<PathBuf> {
  let mut candidates: Vec<PathBuf> = vec![exe_dir.join("web")];
  let mut cur = exe_dir.to_path_buf();
  loop {
    candidates.push(cur.join("build").join("web"));
    if !cur.pop() {
      break;
    }
  }
  candidates.push(
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
      .join("..")
      .join("build")
      .join("web"),
  );
  candidates
    .into_iter()
    .find(|candidate| candidate.join("index.html").exists())
}

#[derive(Serialize, ToSchema)]
struct HealthResponse {
  status: String,
  service: String,
  id: String,
  time: String,
}

/// Spike health check. Untagged in OpenAPI, so it must never appear in the
/// derived AI tool manifest.
#[utoipa::path(
  get,
  path = "/health",
  summary = "Spike health check",
  responses((status = 200, description = "OK", body = HealthResponse))
)]
async fn health() -> Json<HealthResponse> {
  Json(HealthResponse {
    status: "ok".to_string(),
    service: "rtwiki-spike".to_string(),
    id: uuid::Uuid::new_v4().to_string(),
    time: chrono::Utc::now().to_rfc3339(),
  })
}

#[derive(Deserialize)]
struct PingQuery {
  name: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct PingResponse {
  pong: bool,
  name: Option<String>,
  id: String,
}

/// Sample `ai-safe`-tagged route proving tag → manifest derivation.
#[utoipa::path(
  get,
  path = "/api/spike/ping",
  tag = "ai-safe",
  summary = "Spike ping (ai-safe proof)",
  responses((status = 200, description = "Pong", body = PingResponse))
)]
async fn spike_ping(
  axum::extract::Query(query): axum::extract::Query<PingQuery>,
) -> Json<PingResponse> {
  Json(PingResponse {
    pong: true,
    name: query.name,
    id: uuid::Uuid::new_v4().to_string(),
  })
}

/// Spike-only slow handler (Phase 1 task 8): sleeps, then answers 200. It
/// exists solely so the drain test can cancel the shutdown token while this
/// request is in flight and prove graceful shutdown lets it finish. It is
/// registered as a plain Axum route below — never in the OpenAPI document,
/// never `ai-safe`, never part of any production manifest.
async fn spike_slow() -> Json<Value> {
  tokio::time::sleep(std::time::Duration::from_millis(SPIKE_SLOW_DELAY_MS)).await;
  Json(json!({ "slow": true }))
}

/// Derive the AI tool list from a generated OpenAPI document: every operation
/// tagged `ai-safe`, sorted by path then method for a stable manifest. This
/// mirrors the production policy (no second hand-authored tool list).
pub fn tools_from_spec(spec: &Value) -> Vec<Value> {
  let mut tools: Vec<Value> = Vec::new();
  let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
    return tools;
  };
  for (path, item) in paths {
    let Some(operations) = item.as_object() else {
      continue;
    };
    for (method, operation) in operations {
      let tagged = operation
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some("ai-safe")));
      if tagged {
        tools.push(json!({
          "method": method.to_uppercase(),
          "path": path,
          "summary": operation.get("summary"),
          "operationId": operation.get("operationId"),
        }));
      }
    }
  }
  tools.sort_by(|a, b| {
    let path_cmp = a
      .get("path")
      .and_then(Value::as_str)
      .cmp(&b.get("path").and_then(Value::as_str));
    path_cmp.then_with(|| {
      a.get("method")
        .and_then(Value::as_str)
        .cmp(&b.get("method").and_then(Value::as_str))
    })
  });
  tools
}

/// Build the spike router: OpenAPI-annotated API routes, `/openapi.json`,
/// the derived `/api/ai/tools` manifest, static assets, and tracing.
pub fn build_router(web_dir: Option<PathBuf>) -> Router {
  // NOTE: `routes!` folds every handler into ONE `MethodRouter`, so two GET
  // handlers in a single `routes!(...)` call panic ("Overlapping method
  // route"). Register each path with its own `.routes(...)` call instead
  // (the pattern used by utoipa-axum's own tests).
  let (api_router, api) = OpenApiRouter::new()
    .routes(routes!(health))
    .routes(routes!(spike_ping))
    .split_for_parts();
  let spec: Value = serde_json::to_value(&api).unwrap_or_else(|err| {
    log::error!("Spike OpenAPI serialization failed: {err}");
    json!({})
  });

  let openapi_spec = spec.clone();
  let tools_spec = spec.clone();
  let mut router = api_router
    // Spike-only drain proof (Phase 1 task 8); deliberately outside the
    // OpenApiRouter so it never enters the spec or the AI tool manifest.
    .route("/api/spike/slow", get(spike_slow))
    .route(
      "/openapi.json",
      get(move || {
        let value = openapi_spec.clone();
        async move { Json(value) }
      }),
    )
    .route(
      "/api/ai/tools",
      get(move || {
        let value = tools_spec.clone();
        async move {
          let tools = tools_from_spec(&value);
          let count = tools.len();
          Json(json!({ "tools": tools, "count": count }))
        }
      }),
    );

  if let Some(dir) = web_dir {
    router = router.fallback_service(ServeDir::new(dir));
  }

  router.layer(TraceLayer::new_for_http())
}
