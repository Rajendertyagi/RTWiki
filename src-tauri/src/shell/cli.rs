//! The shell's command-line flags, independent of the disposable Phase 1
//! spike.
//!
//! Parsing is a tolerant token scan, not clap: an unknown argument is
//! skipped and can never discard a recognised flag, so existing launch
//! behaviour (`--browser`, single-instance args) can never break startup.
//! After the Phase 9 cutover the shell hosts the backend in-process, so the
//! port/browser flags describe the shell itself (they used to be passed down
//! to `RTWikiServer.exe`). `--spike-port` is kept for the Phase 1 spike's own
//! test scaffolding and parse compatibility; the shell no longer starts the
//! spike listener.

/// CLI flags for the shell.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cli {
  /// Embedded spike backend port (overrides `RTWIKI_SPIKE_PORT`).
  pub spike_port: Option<u16>,
  /// Browser mode (existing shell behaviour).
  pub browser: bool,
  /// Suppress opening the system browser (browser mode only).
  pub no_open: bool,
  /// Override the listening port for this launch (`--port 8081`).
  pub port: Option<u16>,
}

/// A port argument: a `u16` in `1..=65535`. Port 0 means "let the OS pick"
/// and is rejected, preserving the old clap `range(1..)`.
fn parse_port(token: &str) -> Option<u16> {
  token.parse::<u16>().ok().filter(|port| *port != 0)
}

impl Cli {
  /// Parse process args tolerantly: a malformed or missing value only
  /// leaves its own option unset, and unknown arguments are skipped.
  pub fn try_parse_or_default() -> Self {
    Self::parse(std::env::args().skip(1))
  }

  /// The token scan, without the program name (exposed for tests).
  ///
  /// - `--browser` / `--no-open`: set on exact match.
  /// - `--port <n>` / `--spike-port <n>`: the next token is consumed only
  ///   when it parses as a port; otherwise it is left for the main loop.
  /// - `--port=<n>` / `--spike-port=<n>`: the suffix is parsed; a bad
  ///   suffix leaves the option unset and never consumes the next token.
  /// - Unknown `--token`: skipped. In the space form one following token
  ///   that is not a flag is skipped too, as a possible value.
  pub fn parse<I>(args: I) -> Self
  where
    I: IntoIterator<Item = String>,
  {
    let mut cli = Self::default();
    let mut tokens = args.into_iter().peekable();
    while let Some(token) = tokens.next() {
      match token.as_str() {
        "--browser" => cli.browser = true,
        "--no-open" => cli.no_open = true,
        "--port" => {
          if let Some(value) = tokens.next_if(|next| parse_port(next).is_some()) {
            cli.port = parse_port(&value);
          }
        }
        "--spike-port" => {
          if let Some(value) = tokens.next_if(|next| parse_port(next).is_some()) {
            cli.spike_port = parse_port(&value);
          }
        }
        _ => {
          if let Some(value) = token.strip_prefix("--port=") {
            cli.port = parse_port(value);
          } else if let Some(value) = token.strip_prefix("--spike-port=") {
            cli.spike_port = parse_port(value);
          } else if token.starts_with("--") {
            // Unknown flag: skip it. In the space form, skip one following
            // token as its possible value, but never a flag: a recognised
            // flag after an unknown one must still be processed.
            if !token.contains('=') {
              tokens.next_if(|next| !next.starts_with('-'));
            }
          }
        }
      }
    }
    cli
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn parse(args: &[&str]) -> Cli {
    Cli::parse(args.iter().map(|arg| (*arg).to_string()))
  }

  #[test]
  fn parses_each_flag() {
    assert!(parse(&["--browser"]).browser);
    assert!(parse(&["--no-open"]).no_open);
    assert_eq!(parse(&["--port", "8081"]).port, Some(8081));
    assert_eq!(parse(&["--spike-port", "18081"]).spike_port, Some(18081));
    assert_eq!(parse(&[]), Cli::default());
  }

  #[test]
  fn parses_combined_flags() {
    let cli = parse(&[
      "--browser",
      "--no-open",
      "--port",
      "8081",
      "--spike-port",
      "18081",
    ]);
    assert!(cli.browser);
    assert!(cli.no_open);
    assert_eq!(cli.port, Some(8081));
    assert_eq!(cli.spike_port, Some(18081));
  }

  #[test]
  fn unknown_arguments_never_discard_a_recognised_flag() {
    assert_eq!(
      parse(&["--port", "8081", "--unknown-flag"]).port,
      Some(8081)
    );
    assert!(parse(&["--browser", "--unknown-flag"]).browser);
    assert!(parse(&["--no-open", "--unknown-flag"]).no_open);
  }

  #[test]
  fn parses_the_equals_form() {
    let cli = parse(&["--port=8081", "--spike-port=18081"]);
    assert_eq!(cli.port, Some(8081));
    assert_eq!(cli.spike_port, Some(18081));
  }

  #[test]
  fn rejects_port_zero() {
    // Port 0 asks the OS for an arbitrary port; the old clap range rejected it.
    assert_eq!(parse(&["--port", "0"]), Cli::default());
    assert_eq!(parse(&["--port=0"]), Cli::default());
  }

  #[test]
  fn unknown_only_argv_yields_defaults() {
    // `value` is skipped as the unknown flag's possible value; `-x` is not.
    assert_eq!(parse(&["--unknown", "value", "-x"]), Cli::default());
  }

  #[test]
  fn a_flag_token_is_never_eaten_as_a_value() {
    // Regression: `--spike-port` must not consume `--port` as its value,
    // which would silently drop the listening-port override.
    let cli = parse(&["--spike-port", "--port", "8081"]);
    assert_eq!(cli.spike_port, None);
    assert_eq!(cli.port, Some(8081));
  }
}
