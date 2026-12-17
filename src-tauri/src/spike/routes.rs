use super::tools::{spike_tool_groups, tools_from_spec_for_group, AiToolsQuery};
use super::SPIKE_SLOW_DELAY_MS;
use axum::{
  extract::{Multipart, Query},
  http::StatusCode,
  routing::get,
  Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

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
  while let Some(field) = multipart
    .next_field()
    .await
    .map_err(|_| StatusCode::BAD_REQUEST)?
  {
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
