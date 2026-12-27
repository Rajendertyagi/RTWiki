//! UTF-16 slicing and checksums.

/// JS `String.prototype.slice(0, maxUnits)` over UTF-16 code units, never
/// splitting a surrogate pair. Returns the slice and whether anything was
/// dropped (`text.length > maxUnits`).
pub fn slice_utf16_units(text: &str, max_units: usize) -> (String, bool) {
  let truncated = crate::documents::trait_api::utf16_len(text) > max_units;
  let mut out = String::new();
  let mut units = 0usize;
  for ch in text.chars() {
    let width = ch.len_utf16();
    if units + width > max_units {
      break;
    }
    out.push(ch);
    units += width;
  }
  (out, truncated)
}

use sha2::{Digest, Sha256};

/// SHA-256 of the bytes, lowercase hex, first 32 characters — exactly Bun's
/// `checksumOf` (`Bun.CryptoHasher('sha256').digest('hex').slice(0, 32)`).
pub fn checksum_of(bytes: &[u8]) -> String {
  let digest = sha256(bytes);
  let mut hex = String::with_capacity(32);
  for byte in digest.iter().take(16) {
    use std::fmt::Write;
    let _ = write!(&mut hex, "{byte:02x}");
  }
  hex
}

/// SHA-256 digest via the workspace-pinned `sha2` crate (`=0.11.1`).
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
  Sha256::digest(bytes).into()
}
