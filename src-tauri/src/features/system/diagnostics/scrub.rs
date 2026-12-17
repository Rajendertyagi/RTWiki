//! Scrubbing — ports of `scrubField` (`client-errors.ts:26-39`) and
//! `scrubToken` (`client-debug-events.ts:29-36`).

pub(super) fn scrub_secrets(value: &str, secrets: &[String]) -> String {
  let mut scrubbed = value.to_string();
  for secret in secrets {
    if !secret.is_empty() {
      scrubbed = scrubbed.replace(secret.as_str(), "[redacted]");
    }
  }
  scrubbed
}

/// Removes known secrets, control characters and excess whitespace
/// from an accepted client-error field.
pub(super) fn scrub_field(value: &str, secrets: &[String]) -> String {
  let scrubbed = scrub_secrets(value, secrets);
  // Control runs become one space, whitespace runs collapse to one
  // space, and the result is trimmed — Bun's three replaces in order.
  let mut out = String::with_capacity(scrubbed.len());
  let mut in_space = false;
  for ch in scrubbed.chars() {
    let ch = if (ch <= '\u{1f}') || ch == '\u{7f}' {
      ' '
    } else {
      ch
    };
    if ch.is_whitespace() {
      if !in_space {
        out.push(' ');
        in_space = true;
      }
    } else {
      out.push(ch);
      in_space = false;
    }
  }
  out.trim().to_string()
}

/// Scrubs known secrets from an accepted debug-event token field
/// (no control/whitespace normalization, as in Bun).
pub(super) fn scrub_token(value: &str, secrets: &[String]) -> String {
  scrub_secrets(value, secrets)
}
