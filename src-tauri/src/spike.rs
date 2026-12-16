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
//!
//! Phase 1 task 10 parity extension: three further `ai-safe` spike routes
//! under `/api/spike/...` exercise the metadata the Bun manifest must
//! preserve — a GET with a required path parameter plus optional query
//! parameters, a POST with an inline JSON request body, and a POST with an
//! inline `multipart/form-data` file body — and `tools_from_spec` now
//! derives the exact Bun tool shape (`name`, `description`, `method`,
//! `path`, `parameters`, `requestBody`; `src/server/openapi/index.ts`
//! `deriveAiTools`) instead of a reduced summary. Group filtering mirrors
//! the Bun `/api/ai/tools` rule (group = first segment after `/api/`,
//! `src/server/app.ts`); the spike has no settings DB, so the group/enabled
//! inputs arrive as query parameters — a spike-only analogue, never a
//! production input (see the parity report gaps).

use axum::{
  extract::{Multipart, Query},
  http::StatusCode,
  routing::get,
  Json, Router,
};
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
///
/// After the Phase 9 cutover the shell hosts the backend in-process, so the
/// port/browser flags describe the shell itself (they used to be passed down
/// to `RTWikiServer.exe`). `--spike-port` is kept for the Phase 1 spike's own
/// test scaffolding; the shell no longer starts the spike listener.
#[derive(Parser, Debug, Default)]
#[command(name = "rtwiki", about = "RTWiki desktop shell")]
pub struct Cli {
  /// Embedded spike backend port (overrides `RTWIKI_SPIKE_PORT`).
  #[arg(long = "spike-port", help = "Embedded spike backend port (default 18080)")]
  pub spike_port: Option<u16>,
  /// Browser mode (existing shell behaviour; parsed for completeness).
  #[arg(long = "browser", help = "Browser mode")]
  pub browser: bool,
  /// Suppress opening the system browser (browser mode only).
  #[arg(long = "no-open", help = "Do not open the system browser")]
  pub no_open: bool,
  /// Override the listening port for this launch (`--port 8081`).
  #[arg(long = "port", value_parser = clap::value_parser!(u16).range(1..), help = "Listening port override")]
  pub port: Option<u16>,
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

#[derive(Deserialize)]
struct SpikePageQuery {
  q: Option<String>,
  limit: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct SpikePageResponse {
  id: String,
  q: Option<String>,
  limit: Option<i64>,
}

/// Spike analogue of Bun `GET /api/pages/{id}` (required path param) combined
/// with `GET /api/pages?q=&limit=` (optional query params): proves utoipa
/// `params(...)` emits `in`/`name`/`required`/`schema` for both locations.
/// `operation_id` is pinned explicitly to the Bun camelCase convention
/// (`getApiPagesById`); utoipa's auto-generated id would be the snake_case
/// function name — see the parity report.
#[utoipa::path(
  get,
  path = "/api/spike/pages/{id}",
  operation_id = "getApiSpikePagesById",
  tag = "ai-safe",
  summary = "Get a spike page by id",
  description = "Spike analogue of Bun GET /api/pages/{id} plus the q/limit query parameters of GET /api/pages.",
  params(
    ("id" = String, Path, description = "Page id"),
    ("q" = Option<String>, Query, description = "Optional search substring"),
    ("limit" = Option<i64>, Query, description = "Optional result limit"),
  ),
  responses(
    (status = 200, description = "Spike page", body = SpikePageResponse),
    (status = 404, description = "Not found"),
  )
)]
async fn spike_get_page(
  axum::extract::Path(id): axum::extract::Path<String>,
  Query(query): Query<SpikePageQuery>,
) -> Json<SpikePageResponse> {
  Json(SpikePageResponse {
    id,
    q: query.q,
    limit: query.limit,
  })
}

#[derive(Deserialize, ToSchema)]
#[allow(dead_code)] // `content` is accepted for schema parity; the spike echoes only id/title.
struct CreateSpikePageRequest {
  #[schema(min_length = 1, max_length = 200, example = "Spike page")]
  title: String,
  #[schema(example = "Spike content")]
  content: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct CreateSpikePageResponse {
  id: String,
  title: String,
}

/// Spike analogue of Bun `POST /api/pages`: a required JSON body. The body
/// schema is `inline(...)` so the generated requestBody carries the object
/// schema itself, exactly as Bun's Zod-derived inline schema does, instead
/// of a `$ref` into `components/schemas`.
#[utoipa::path(
  post,
  path = "/api/spike/pages",
  operation_id = "postApiSpikePages",
  tag = "ai-safe",
  summary = "Create a spike page",
  description = "Spike analogue of Bun POST /api/pages (JSON request body).",
  request_body(content = inline(CreateSpikePageRequest), content_type = "application/json", description = "Spike page to create"),
  responses(
    (status = 201, description = "Created spike page", body = CreateSpikePageResponse),
    (status = 400, description = "Invalid input"),
  )
)]
async fn spike_create_page(
  Json(body): Json<CreateSpikePageRequest>,
) -> (StatusCode, Json<CreateSpikePageResponse>) {
  (
    StatusCode::CREATED,
    Json(CreateSpikePageResponse {
      id: uuid::Uuid::new_v4().to_string(),
      title: body.title,
    }),
  )
}

// Documentation-only multipart form schema. The handler below reads the
// real `Multipart` extractor; this struct exists so utoipa emits the same
// shape as Bun's shared `MULTIPART_FILE_REQUEST_BODY`
// (`src/server/openapi/index.ts`): a required binary `file` field. The
// schema struct is not the extractor type, so the two can drift — recorded
// as a parity gap with its remedy. Plain `//` comments, not `///`: a doc
// comment here would become a schema-level `description` in the inline
// schema, which Bun's multipart schema does not carry.
#[derive(ToSchema)]
#[allow(dead_code)] // Documentation-only schema; the handler reads the Multipart extractor.
struct SpikeUploadForm {
  /// The file to upload.
  #[schema(format = "binary")]
  file: String,
  /// Optional page title; defaults to the file name.
  #[schema(min_length = 1, max_length = 200)]
  title: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct SpikeUploadResponse {
  filename: Option<String>,
  size: u64,
}

/// Spike analogue of Bun `POST /api/attachments`: a required
/// `multipart/form-data` file body, again `inline(...)` to match Bun's
/// inline object schema rather than a `$ref`.
#[utoipa::path(
  post,
  path = "/api/spike/attachments",
  operation_id = "postApiSpikeAttachments",
  tag = "ai-safe",
  summary = "Upload a spike attachment",
  description = "Spike analogue of Bun POST /api/attachments (multipart file body).",
  request_body(content = inline(SpikeUploadForm), content_type = "multipart/form-data", description = "Spike file to upload"),
  responses(
    (status = 201, description = "Stored spike attachment", body = SpikeUploadResponse),
    (status = 400, description = "Invalid multipart body"),
  )
)]
async fn spike_upload_attachment(
  mut multipart: Multipart,
) -> Result<(StatusCode, Json<SpikeUploadResponse>), StatusCode> {
  let mut filename: Option<String> = None;
  let mut size: u64 = 0;
  while let Some(field) = multipart.next_field().await.map_err(|_| StatusCode::BAD_REQUEST)? {
    if field.name() == Some("file") {
      filename = field.file_name().map(str::to_string);
      let bytes = field.bytes().await.map_err(|_| StatusCode::BAD_REQUEST)?;
      size = bytes.len() as u64;
    }
  }
  Ok((
    StatusCode::CREATED,
    Json(SpikeUploadResponse { filename, size }),
  ))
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

/// The AI-tool group of a path, mirroring Bun `src/server/app.ts`: the first
/// segment after `/api/` (`/api/pages/{id}` → `pages`). Paths outside `/api/`
/// have no group (`""`, which no enabled group map contains).
pub fn tool_group_for_path(path: &str) -> &str {
  match path.strip_prefix("/api/") {
    Some(rest) => rest.split('/').next().unwrap_or(""),
    None => "",
  }
}

/// Bun `deriveAiTools` name fallback (`src/server/openapi/index.ts`):
/// `` `${method.toLowerCase()}${path.replace(/[^A-Za-z0-9]+/g, '_')}` `` —
/// each run of non-alphanumerics collapses to one underscore.
fn fallback_tool_name(method: &str, path: &str) -> String {
  let mut sanitized = String::with_capacity(path.len());
  let mut in_run = false;
  for ch in path.chars() {
    if ch.is_ascii_alphanumeric() {
      sanitized.push(ch);
      in_run = false;
    } else if !in_run {
      sanitized.push('_');
      in_run = true;
    }
  }
  format!("{}{sanitized}", method.to_lowercase())
}

/// Derive the AI tool list from a generated OpenAPI document: every operation
/// tagged `ai-safe`, projected to the exact Bun tool shape
/// (`src/server/openapi/index.ts` `deriveAiTools`): `name` (operationId, or
/// the Bun fallback), `description` (summary, else description, else `""`),
/// `method`, `path`, `parameters` (else `[]`), `requestBody` (else `null`).
/// This mirrors the production policy (no second hand-authored tool list).
/// Sorted by path then method for a stable manifest — Bun iterates spec
/// insertion order instead; see the parity report.
pub fn tools_from_spec(spec: &Value) -> Vec<Value> {
  tools_from_spec_for_group(spec, None)
}

/// `tools_from_spec` with Bun group filtering (`src/server/app.ts`):
/// `None` is "enabled with every group on" (all `ai-safe` tools);
/// `Some(group)` keeps only tools whose group (first segment after `/api/`)
/// equals `group` — the spike analogue of a settings map with one group on.
pub fn tools_from_spec_for_group(spec: &Value, group: Option<&str>) -> Vec<Value> {
  let mut tools: Vec<Value> = Vec::new();
  let Some(paths) = spec.get("paths").and_then(Value::as_object) else {
    return tools;
  };
  for (path, item) in paths {
    if let Some(wanted) = group {
      if tool_group_for_path(path) != wanted {
        continue;
      }
    }
    let Some(operations) = item.as_object() else {
      continue;
    };
    for (method, operation) in operations {
      let tagged = operation
        .get("tags")
        .and_then(Value::as_array)
        .is_some_and(|tags| tags.iter().any(|tag| tag.as_str() == Some("ai-safe")));
      if tagged {
        let name = operation
          .get("operationId")
          .and_then(Value::as_str)
          .filter(|id| !id.is_empty())
          .map(str::to_string)
          .unwrap_or_else(|| fallback_tool_name(method, path));
        let description = operation
          .get("summary")
          .and_then(Value::as_str)
          .or_else(|| operation.get("description").and_then(Value::as_str))
          .unwrap_or("")
          .to_string();
        tools.push(json!({
          "name": name,
          "description": description,
          "method": method.to_uppercase(),
          "path": path,
          "parameters": operation.get("parameters").cloned().unwrap_or_else(|| json!([])),
          "requestBody": operation.get("requestBody").cloned().unwrap_or(Value::Null),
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

/// Spike-only analogue of the Bun AI-tools settings envelope: the distinct
/// groups present in the spec, each `true` when included by the current
/// filter. Bun reads these booleans from the settings DB
/// (`src/server/app.ts`); the spike derives them from its query parameters.
fn spike_tool_groups(spec: &Value, group: Option<&str>, enabled: bool) -> Value {
  let mut groups = serde_json::Map::new();
  for tool in tools_from_spec(spec) {
    if let Some(path) = tool.get("path").and_then(Value::as_str) {
      let name = tool_group_for_path(path).to_string();
      let included = enabled && group.is_none_or(|wanted| wanted == name);
      groups.insert(name, json!(included));
    }
  }
  Value::Object(groups)
}

#[derive(Deserialize)]
struct AiToolsQuery {
  group: Option<String>,
  enabled: Option<bool>,
}

/// Build the spike router: OpenAPI-annotated API routes, `/openapi.json`,
/// the derived `/api/ai/tools` manifest, static assets, and tracing.
pub fn build_router(web_dir: Option<PathBuf>) -> Router {
  // NOTE: `routes!` folds every handler into ONE `MethodRouter`, so two GET
  // handlers in a single `routes!(...)` call panic ("Overlapping method
  // route"). Register each path with its own `.routes(...)` call instead
  // (the pattern used by utoipa-axum's own tests).
  let (api_router, mut api) = OpenApiRouter::new()
    .routes(routes!(health))
    .routes(routes!(spike_ping))
    .routes(routes!(spike_get_page))
    .routes(routes!(spike_create_page))
    .routes(routes!(spike_upload_attachment))
    .split_for_parts();
  // utoipa-axum defaults `info` to its own crate metadata (title
  // "utoipa-axum", its maintainer as contact). Mirror Bun's
  // `OPENAPI_DOCUMENTATION` (`src/server/openapi/index.ts`) instead.
  api.info.title = "RTWiki API".to_string();
  api.info.version = env!("CARGO_PKG_VERSION").to_string();
  api.info.description = Some(
    "RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent."
      .to_string(),
  );
  api.info.contact = None;
  api.info.license = None;
  api.info.terms_of_service = None;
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
      get(move |Query(query): Query<AiToolsQuery>| {
        let value = tools_spec.clone();
        async move {
          // Bun envelope (`src/server/app.ts`): disabled → empty tools with
          // `enabled: false`; enabled → group-filtered tools. The spike has
          // no settings DB, so `?enabled=`/`?group=` stand in for the stored
          // settings — a spike-only analogue (production must read the DB,
          // never caller-supplied query parameters).
          let enabled = query.enabled.unwrap_or(true);
          let groups = spike_tool_groups(&value, query.group.as_deref(), enabled);
          let tools = if enabled {
            tools_from_spec_for_group(&value, query.group.as_deref())
          } else {
            Vec::new()
          };
          let count = tools.len();
          Json(json!({
            "tools": tools,
            "enabled": enabled,
            "groups": groups,
            "count": count,
          }))
        }
      }),
    );

  if let Some(dir) = web_dir {
    router = router.fallback_service(ServeDir::new(dir));
  }

  router.layer(TraceLayer::new_for_http())
}
