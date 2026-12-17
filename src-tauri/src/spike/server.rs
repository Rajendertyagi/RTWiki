use super::routes::build_router;
use super::{SpikeError, SpikeState, SPIKE_DEFAULT_PORT, SPIKE_PORT_ENV};
use axum::Router;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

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
