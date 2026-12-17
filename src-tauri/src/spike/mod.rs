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

mod routes;
mod server;
mod tools;

pub use routes::build_router;
pub use server::{bind_listener, resolve_port, serve_on, shutdown, start};
pub use tools::{tool_group_for_path, tools_from_spec, tools_from_spec_for_group};

use clap::Parser;
use std::net::SocketAddr;
use tokio_util::sync::CancellationToken;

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
