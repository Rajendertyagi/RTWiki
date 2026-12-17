use super::health::{adaptive_sleep, base_url, http_exchange, status_ok};
use super::settings::SIDECAR_FILENAME;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
/// Win32 CREATE_NO_WINDOW: keeps the sidecar fully headless on launch.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Spawns the sidecar with stdio detached. On Windows the child gets no
/// console window so no terminal flashes on launch.
pub fn spawn_sidecar(exe_dir: &Path, port: u16) -> std::io::Result<Child> {
    let exe: PathBuf = exe_dir.join(SIDECAR_FILENAME);
    if !exe.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("sidecar not found: {}", exe.display()),
        ));
    }
    let _ = std::fs::create_dir_all(exe_dir.join("logs"));
    let stderr_target = exe_dir.join("logs").join("sidecar.stderr.log");
    let mut cmd = Command::new(&exe);
    cmd.args(["--no-open", "--port", &port.to_string()]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    match std::fs::File::create(&stderr_target) {
        Ok(f) => { cmd.stderr(std::process::Stdio::from(f)); }
        Err(_) => { cmd.stderr(Stdio::null()); }
    }
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    // Keep the sidecar fully headless.
    cmd.creation_flags(CREATE_NO_WINDOW);
  }
  cmd.spawn()
}

/// Fetches the per-launch shutdown token. Returns None when the server is
/// unreachable or refuses the request.
fn fetch_shutdown_token(port: u16) -> Option<String> {
  let request = format!(
    "GET /api/shutdown/token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
  );
  let response = http_exchange(port, &request)?;
  if !status_ok(&response) {
    return None;
  }
  // Parse the JSON body properly instead of scanning for a quoted key: the
  // endpoint returns `{"token": "..."}` and a hand-rolled scan breaks on
  // escaped characters or a different key order.
  let body = response.split_once("\r\n\r\n")?.1;
  let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
  let token = parsed.get("token")?.as_str()?;
  (!token.is_empty()).then(|| token.to_string())
}

/// Asks the server to shut itself down, then waits for the child to exit within
/// ONE total budget. The server's own internal limits (2s drain + 3s full save)
/// stay inside it; 8s leaves margin. The child's exit is the proof of completion
/// — there is no log-string polling. If the budget expires the child is force
/// killed and a warning is logged. Returns true when the child exited on its own.
pub fn shutdown_sidecar(child: &mut Child, port: u16) -> bool {
  if let Some(token) = fetch_shutdown_token(port) {
    let request = format!(
      "POST /api/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
       x-rtwiki-shutdown-token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = http_exchange(port, &request);
  }
  let started = Instant::now();
  let deadline = started + SHUTDOWN_TIMEOUT;
  loop {
    match child.try_wait() {
      Ok(Some(_)) => return true,
      Ok(None) => {
        if Instant::now() >= deadline {
          log::warn!("Server did not exit within the {SHUTDOWN_TIMEOUT:?} budget; force-stopping it");
          let _ = child.kill();
          return false;
        }
        adaptive_sleep(started);
      }
      Err(_) => return false,
    }
  }
}

/// Opens the running server in the default browser (browser-mode fallback).
pub fn open_in_browser(port: u16) {
  let _ = opener::open_browser(base_url(port));
}
