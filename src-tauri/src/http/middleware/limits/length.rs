//! `Content-Length` precheck parsing: JS `Number(header)` semantics.

/// JS `Number(header)` for the Content-Length precheck
/// (`read-json.ts:70-71`): returns the finite numeric value, or
/// `None` when JS would get NaN/Infinity (the precheck is then
/// skipped, exactly as Bun's `Number.isFinite` guard does).
/// Accepts the forms `Number()` accepts that a plain `usize`
/// parse rejects — exponent (`1e3`), fractional (`1.5`), and
/// radix-prefixed (`0x10`, `0b101`, `0o17`) — plus surrounding
/// whitespace and the empty string (`Number("") === 0`).
pub(crate) fn declared_content_length(raw: &str) -> Option<f64> {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return Some(0.0);
  }
  // Radix-prefixed forms: JS allows no sign on these (`Number("-0x10")`
  // is NaN), so only an unsigned `0x`/`0b`/`0o` prefix qualifies.
  let lower = trimmed.to_ascii_lowercase();
  for (prefix, radix) in [("0x", 16u32), ("0b", 2u32), ("0o", 8u32)] {
    if let Some(digits) = lower.strip_prefix(prefix) {
      if digits.is_empty() {
        return None;
      }
      return u64::from_str_radix(digits, radix).ok().map(|v| v as f64);
    }
  }
  // Decimal/exponent/fractional forms via f64; non-finite results
  // (`Infinity`, overflow to infinity) are skipped like Bun's guard.
  match trimmed.parse::<f64>() {
    Ok(value) if value.is_finite() => Some(value),
    _ => None,
  }
}
