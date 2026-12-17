//! Magic checks (Bun `looksLikeAContainer`, document-detect.ts:147-152) and
//! text decoding.

/// Whether the bytes start with the ZIP local-file header.
pub(super) fn looks_like_zip(bytes: &[u8]) -> bool {
  bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4b && bytes[2] == 0x03 && bytes[3] == 0x04
}

pub(super) fn looks_like_pdf(bytes: &[u8]) -> bool {
  bytes.len() >= 4 && bytes[0] == 0x25 && bytes[1] == 0x50 && bytes[2] == 0x44 && bytes[3] == 0x46
}

pub(super) fn looks_like_rtf(bytes: &[u8]) -> bool {
  bytes.len() >= 5 && &bytes[0..5] == b"{\\rtf"
}

pub(super) const CFB_SIGNATURE: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

pub(super) fn is_cfb(bytes: &[u8]) -> bool {
  bytes.len() >= 8 && bytes[0..8] == CFB_SIGNATURE
}

/// Whether a buffer is plausibly text — exact port of `looksLikeText`
/// (`document-detect.ts:520-533`): first 8192 bytes, any NUL refuses,
/// control bytes (other than tab/LF/CR) must stay under 30%.
pub fn looks_like_text(bytes: &[u8]) -> bool {
  if bytes.is_empty() {
    return false;
  }
  let sample = &bytes[..bytes.len().min(8192)];
  let mut suspicious = 0usize;
  for &byte in sample {
    if byte == 0 {
      return false;
    }
    let allowed_whitespace = byte == 0x09 || byte == 0x0a || byte == 0x0d;
    let printable = byte >= 0x20 && byte != 0x7f;
    if !allowed_whitespace && !printable {
      suspicious += 1;
    }
  }
  (suspicious as f64 / sample.len() as f64) < 0.3
}

/// Decode text bytes — exact port of `decodeText` (`document-detect.ts:
/// 544-559`): BOM-aware UTF-8/UTF-16, fatal UTF-8 first, Windows-1252
/// fallback so text is never lost. Borrows when the input already is valid
/// UTF-8, so callers that only need a `&str` never allocate.
pub fn decode_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
  use std::borrow::Cow;
  if bytes.len() >= 3 && bytes[0] == 0xef && bytes[1] == 0xbb && bytes[2] == 0xbf {
    return Cow::Owned(String::from_utf8_lossy(&bytes[3..]).into_owned());
  }
  if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
    return Cow::Owned(decode_utf16(&bytes[2..], true));
  }
  if bytes.len() >= 2 && bytes[0] == 0xfe && bytes[1] == 0xff {
    return Cow::Owned(decode_utf16(&bytes[2..], false));
  }
  match std::str::from_utf8(bytes) {
    Ok(text) => Cow::Borrowed(text),
    Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0,
  }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
  // Stream the code units through `char::decode_utf16` instead of
  // materialising a `Vec<u16>` for the whole buffer.
  let units = bytes.as_chunks::<2>().0.iter().map(|pair| {
    if little_endian {
      u16::from_le_bytes([pair[0], pair[1]])
    } else {
      u16::from_be_bytes([pair[0], pair[1]])
    }
  });
  let mut out = String::with_capacity(bytes.len());
  for decoded in char::decode_utf16(units) {
    out.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
  }
  out
}

#[cfg(test)]
mod tests {
  use super::super::detect_document;
  use super::super::DetectedDocument;
  use super::*;
  use crate::documents::trait_api::{DocumentFormat, DocumentParseError, ParseLimits};

  fn limits() -> ParseLimits {
    ParseLimits::default()
  }

  #[test]
  fn detects_pdf_by_magic() {
    let detected = detect_document(b"%PDF-1.7 garbage", None, &limits()).unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Pdf
      }
    );
  }

  #[test]
  fn detects_rtf_and_tex_hint() {
    let detected = detect_document(b"{\\rtf1\\ansi hello}", None, &limits()).unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Rtf
      }
    );
    let detected = detect_document(
      b"\\documentclass{article} body",
      Some("application/x-tex"),
      &limits(),
    )
    .unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Tex
      }
    );
    // Binary renamed .tex is not decoded as LaTeX.
    let err =
      detect_document(&[0u8, 1, 2, 3, 4, 5], Some("application/x-tex"), &limits()).unwrap_err();
    assert_eq!(err, DocumentParseError::UnsupportedType);
  }

  #[test]
  fn looks_like_text_matches_bun_heuristic() {
    assert!(looks_like_text(b"plain text\twith\nnewlines\r\n"));
    assert!(!looks_like_text(b""));
    assert!(!looks_like_text(b"has\x00nul"));
    // High bytes count as printable in Bun's heuristic.
    assert!(looks_like_text("café résumé".as_bytes()));
  }

  #[test]
  fn decode_text_honours_boms_and_falls_back_to_windows1252() {
    assert_eq!(decode_text(&[0xef, 0xbb, 0xbf, b'a']), "a");
    let mut le = vec![0xff, 0xfe];
    le.extend_from_slice(
      "hé"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect::<Vec<_>>()
        .as_slice(),
    );
    assert_eq!(decode_text(&le), "hé");
    // 0x93/0x94 are curly quotes in Windows-1252, invalid UTF-8 alone.
    assert_eq!(decode_text(&[0x93, b'a', 0x94]), "\u{201C}a\u{201D}");
  }
}
