use super::*;

/// JS `Number(raw)` for the pagination parameters (`pages.ts:110-111`):
/// whitespace-trimmed, empty is 0, `0x`/`0b`/`0o` literals accepted,
/// anything unparseable is NaN (which the integer check then refuses).
pub(super) fn js_number(raw: &str) -> f64 {
  let trimmed = raw.trim_matches(is_js_whitespace);
  if trimmed.is_empty() {
    return 0.0;
  }
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2), ("0o", 8)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
  }
  trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

pub(super) fn is_integer(value: f64) -> bool {
  value.is_finite() && value.fract() == 0.0
}

// ---------------------------------------------------------------------------
// Route-layer validation (Zod first-issue messages, probed against the
// installed Zod build; field order is schema declaration order)
// ---------------------------------------------------------------------------
