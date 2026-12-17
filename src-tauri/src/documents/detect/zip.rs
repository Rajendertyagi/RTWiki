//! ZIP: central-directory scan + bounded classification reads.

use crate::documents::trait_api::{DocumentParseError, ParseLimits};
use std::io::Read as _;

/// One central-directory entry: only what detection and limit checks need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntryInfo {
  pub name: String,
  pub method: u16,
  pub compressed_size: u64,
  pub uncompressed_size: u64,
  pub local_header_offset: u64,
}

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const CENTRAL_DIRECTORY_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;

/// Classification reads are capped far below the decompressed ceiling: a
/// `mimetype` entry is tens of bytes and `[Content_Types].xml` a few KiB in
/// every real package. Anything larger is not trusted for classification.
pub(super) const MIMETYPE_READ_CAP: usize = 4096;
pub(super) const CONTENT_TYPES_READ_CAP: usize = 1024 * 1024;

pub(super) fn u16le(bytes: &[u8], offset: usize) -> Option<u16> {
  bytes
    .get(offset..offset + 2)
    .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

pub(super) fn u32le(bytes: &[u8], offset: usize) -> Option<u32> {
  bytes
    .get(offset..offset + 4)
    .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64le(bytes: &[u8], offset: usize) -> Option<u64> {
  bytes
    .get(offset..offset + 8)
    .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// Scan the ZIP central directory without extracting anything. Refuses with
/// `limit_exceeded` when the declared entry count or total uncompressed
/// size crosses `limits` — before any parser sees the bytes — and with
/// `malformed` when the archive structure cannot be read.
pub fn scan_zip_central_directory(
  bytes: &[u8],
  limits: &ParseLimits,
) -> Result<Vec<ZipEntryInfo>, DocumentParseError> {
  // Find the End Of Central Directory record by scanning backwards from
  // the end (comment can be up to 64 KiB).
  let search_start = bytes.len().saturating_sub(22 + 65_536);
  let mut eocd_at: Option<usize> = None;
  let mut pos = bytes.len().saturating_sub(22);
  loop {
    if u32le(bytes, pos) == Some(EOCD_SIGNATURE) {
      let comment_len = u16le(bytes, pos + 20).unwrap_or(0) as usize;
      if pos + 22 + comment_len == bytes.len() {
        eocd_at = Some(pos);
        break;
      }
    }
    if pos <= search_start {
      break;
    }
    pos -= 1;
  }
  let eocd_at = eocd_at.ok_or_else(DocumentParseError::malformed)?;

  let mut total_entries = u16le(bytes, eocd_at + 10)
    .ok_or_else(DocumentParseError::malformed)? as u64;
  let mut cd_offset = u32le(bytes, eocd_at + 16)
    .ok_or_else(DocumentParseError::malformed)? as u64;

  // ZIP64: sentinel values mean the real numbers live in the ZIP64 EOCD.
  if total_entries == 0xffff || cd_offset == 0xffff_ffff {
    let locator_at = eocd_at
      .checked_sub(20)
      .filter(|&at| u32le(bytes, at) == Some(ZIP64_LOCATOR_SIGNATURE))
      .ok_or_else(DocumentParseError::malformed)?;
    let record_offset = u64le(bytes, locator_at + 8)
      .ok_or_else(DocumentParseError::malformed)? as usize;
    if u32le(bytes, record_offset) != Some(ZIP64_EOCD_SIGNATURE) {
      return Err(DocumentParseError::malformed());
    }
    total_entries = u64le(bytes, record_offset + 32)
      .ok_or_else(DocumentParseError::malformed)?;
    cd_offset = u64le(bytes, record_offset + 48)
      .ok_or_else(DocumentParseError::malformed)?;
  }

  if total_entries as usize > limits.max_zip_entries {
    return Err(DocumentParseError::limit_exceeded());
  }

  let mut entries: Vec<ZipEntryInfo> = Vec::new();
  let mut total_uncompressed: u64 = 0;
  let mut cursor = cd_offset as usize;
  for _ in 0..total_entries {
    if u32le(bytes, cursor) != Some(CENTRAL_DIRECTORY_SIGNATURE) {
      return Err(DocumentParseError::malformed());
    }
    let method = u16le(bytes, cursor + 10).ok_or_else(DocumentParseError::malformed)?;
    let mut compressed_size = u32le(bytes, cursor + 20)
      .ok_or_else(DocumentParseError::malformed)? as u64;
    let mut uncompressed_size = u32le(bytes, cursor + 24)
      .ok_or_else(DocumentParseError::malformed)? as u64;
    let name_len = u16le(bytes, cursor + 28).ok_or_else(DocumentParseError::malformed)? as usize;
    let extra_len = u16le(bytes, cursor + 30).ok_or_else(DocumentParseError::malformed)? as usize;
    let comment_len =
      u16le(bytes, cursor + 32).ok_or_else(DocumentParseError::malformed)? as usize;
    let mut local_offset = u32le(bytes, cursor + 42)
      .ok_or_else(DocumentParseError::malformed)? as u64;
    let name_start = cursor + 46;
    let name_end = name_start
      .checked_add(name_len)
      .ok_or_else(DocumentParseError::malformed)?;
    let name_bytes = bytes
      .get(name_start..name_end)
      .ok_or_else(DocumentParseError::malformed)?;
    let name = String::from_utf8_lossy(name_bytes).into_owned();

    // ZIP64 extra field (0x0001): values in fixed order for each field
    // whose 32-bit slot holds the 0xFFFFFFFF sentinel.
    let extra_start = name_end;
    let extra_end = extra_start
      .checked_add(extra_len)
      .ok_or_else(DocumentParseError::malformed)?;
    let extra = bytes
      .get(extra_start..extra_end)
      .ok_or_else(DocumentParseError::malformed)?;
    let mut field_cursor = 0usize;
    while field_cursor + 4 <= extra.len() {
      let tag = u16le(extra, field_cursor).unwrap_or(0);
      let size = u16le(extra, field_cursor + 2).unwrap_or(0) as usize;
      let data_start = field_cursor + 4;
      let data_end = data_start + size;
      if tag == 0x0001 {
        let mut p = data_start;
        if uncompressed_size == 0xffff_ffff {
          uncompressed_size = u64le(extra, p).ok_or_else(DocumentParseError::malformed)?;
          p += 8;
        }
        if compressed_size == 0xffff_ffff {
          compressed_size = u64le(extra, p).ok_or_else(DocumentParseError::malformed)?;
          p += 8;
        }
        if local_offset == 0xffff_ffff {
          local_offset = u64le(extra, p).ok_or_else(DocumentParseError::malformed)?;
        }
      }
      field_cursor = data_end;
    }

    total_uncompressed = total_uncompressed
      .checked_add(uncompressed_size)
      .ok_or_else(DocumentParseError::limit_exceeded)?;
    if total_uncompressed > limits.max_uncompressed_bytes {
      return Err(DocumentParseError::limit_exceeded());
    }

    entries.push(ZipEntryInfo {
      name,
      method,
      compressed_size,
      uncompressed_size,
      local_header_offset: local_offset,
    });
    cursor = extra_end
      .checked_add(comment_len)
      .ok_or_else(DocumentParseError::malformed)?;
  }
  Ok(entries)
}

/// Read one entry's bytes with a hard output cap, for classification only.
/// Returns `None` when the entry cannot be read within the cap (wrong
/// method, corrupt local header, or larger than the cap).
pub(super) fn read_zip_entry_bounded(
  bytes: &[u8],
  entry: &ZipEntryInfo,
  cap: usize,
) -> Option<Vec<u8>> {
  if entry.uncompressed_size as usize > cap {
    return None;
  }
  // A stored entry is returned verbatim, so its *compressed* size is what
  // gets copied: cap it too, or a hostile central directory declaring a tiny
  // uncompressed size while storing the whole upload would bypass the cap.
  if entry.compressed_size as usize > cap {
    return None;
  }
  let offset = entry.local_header_offset as usize;
  if u32le(bytes, offset) != Some(LOCAL_HEADER_SIGNATURE) {
    return None;
  }
  let name_len = u16le(bytes, offset + 26)? as usize;
  let extra_len = u16le(bytes, offset + 28)? as usize;
  let data_start = offset.checked_add(30)?.checked_add(name_len)?.checked_add(extra_len)?;
  let data_end = data_start.checked_add(entry.compressed_size as usize)?;
  let compressed = bytes.get(data_start..data_end)?;
  match entry.method {
    0 => Some(compressed.to_vec()),
    8 => {
      let mut decoder = flate2::read::DeflateDecoder::new(compressed);
      let mut out = Vec::with_capacity(entry.uncompressed_size as usize);
      decoder
        .by_ref()
        .take((cap + 1) as u64)
        .read_to_end(&mut out)
        .ok()?;
      if out.len() > cap {
        return None;
      }
      Some(out)
    }
    _ => None,
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use super::super::detect_document;
  use super::super::DetectedDocument;
  use super::*;
  use crate::documents::trait_api::{DocumentFormat, DocumentParseError, RefusalDetail};

  fn limits() -> ParseLimits {
    ParseLimits::default()
  }

  // --- synthetic ZIP builder (stored entries, correct central directory) ---

  pub(crate) fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
      let offset = out.len() as u32;
      out.extend_from_slice(&LOCAL_HEADER_SIGNATURE.to_le_bytes());
      out.extend_from_slice(&20u16.to_le_bytes()); // version needed
      out.extend_from_slice(&0u16.to_le_bytes()); // flags
      out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
      out.extend_from_slice(&0u16.to_le_bytes()); // time
      out.extend_from_slice(&0u16.to_le_bytes()); // date
      out.extend_from_slice(&0u32.to_le_bytes()); // crc (detection ignores)
      out.extend_from_slice(&(data.len() as u32).to_le_bytes());
      out.extend_from_slice(&(data.len() as u32).to_le_bytes());
      out.extend_from_slice(&(name.len() as u16).to_le_bytes());
      out.extend_from_slice(&0u16.to_le_bytes()); // extra len
      out.extend_from_slice(name.as_bytes());
      out.extend_from_slice(data);

      central.extend_from_slice(&CENTRAL_DIRECTORY_SIGNATURE.to_le_bytes());
      central.extend_from_slice(&20u16.to_le_bytes()); // version made by
      central.extend_from_slice(&20u16.to_le_bytes()); // version needed
      central.extend_from_slice(&0u16.to_le_bytes()); // flags
      central.extend_from_slice(&0u16.to_le_bytes()); // method
      central.extend_from_slice(&0u16.to_le_bytes());
      central.extend_from_slice(&0u16.to_le_bytes());
      central.extend_from_slice(&0u32.to_le_bytes()); // crc
      central.extend_from_slice(&(data.len() as u32).to_le_bytes());
      central.extend_from_slice(&(data.len() as u32).to_le_bytes());
      central.extend_from_slice(&(name.len() as u16).to_le_bytes());
      central.extend_from_slice(&0u16.to_le_bytes()); // extra
      central.extend_from_slice(&0u16.to_le_bytes()); // comment
      central.extend_from_slice(&0u16.to_le_bytes()); // disk
      central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
      central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
      central.extend_from_slice(&offset.to_le_bytes());
      central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
  }

  pub(crate) const CONTENT_TYPES_DOCM: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.ms-word.document.macroEnabled.main+xml\"/></Types>";

  /// Rewrite a regular ZIP's EOCD into the ZIP64 shape: ZIP64 EOCD record +
  /// locator, then a classic EOCD whose fields hold the sentinel values.
  fn with_zip64_eocd(base: Vec<u8>) -> Vec<u8> {
    let eocd_at = base.len() - 22;
    let entries = u16::from_le_bytes([base[eocd_at + 10], base[eocd_at + 11]]) as u64;
    let cd_size = u32::from_le_bytes(base[eocd_at + 12..eocd_at + 16].try_into().unwrap()) as u64;
    let cd_offset = u32::from_le_bytes(base[eocd_at + 16..eocd_at + 20].try_into().unwrap()) as u64;
    let mut out = base[..eocd_at].to_vec();
    let zip64_at = out.len() as u64;
    out.extend_from_slice(&ZIP64_EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&44u64.to_le_bytes()); // size of remainder
    out.extend_from_slice(&45u16.to_le_bytes()); // version made by
    out.extend_from_slice(&45u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u32.to_le_bytes()); // this disk
    out.extend_from_slice(&0u32.to_le_bytes()); // cd disk
    out.extend_from_slice(&entries.to_le_bytes()); // entries on disk
    out.extend_from_slice(&entries.to_le_bytes()); // entries total
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&ZIP64_LOCATOR_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // disk with zip64 eocd
    out.extend_from_slice(&zip64_at.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // total disks
    out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
    out.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
  }

  #[test]
  fn zip64_eocd_is_read_and_limited() {
    let zip = with_zip64_eocd(build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_DOCM),
      ("word/document.xml", b"<w:document/>"),
    ]));
    assert_eq!(
      detect_document(&zip, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Docm
      },
      "ZIP64 EOCD values are read"
    );

    // The entry ceiling applies to the ZIP64 entry count, not the sentinel.
    let mut small = limits();
    small.max_zip_entries = 1;
    assert_eq!(
      detect_document(&zip, None, &small).unwrap_err().refusal_detail(),
      Some(RefusalDetail::LimitExceeded)
    );

    // A sentinel EOCD without its locator is malformed, not a guess.
    let mut broken = zip.clone();
    let locator_at = broken.len() - 22 - 20;
    broken[locator_at] = 0;
    assert_eq!(
      detect_document(&broken, None, &limits()).unwrap_err(),
      DocumentParseError::malformed()
    );
  }

  #[test]
  fn read_zip_entry_bounded_caps_stored_compressed_size() {
    // Hostile central directory: the declared uncompressed size is inside
    // the cap, but the stored entry actually carries a much larger
    // compressed payload. The cap must apply to what is copied.
    let data = vec![b'A'; 64 * 1024];
    let zip = build_zip(&[("mimetype", &data)]);
    let eocd_at = zip.len() - 22;
    let cd_offset =
      u32::from_le_bytes(zip[eocd_at + 16..eocd_at + 20].try_into().unwrap()) as usize;
    let mut hostile = zip;
    hostile[cd_offset + 24..cd_offset + 28].copy_from_slice(&16u32.to_le_bytes());
    let entries = scan_zip_central_directory(&hostile, &limits()).unwrap();
    assert_eq!(entries[0].uncompressed_size, 16);
    assert_eq!(entries[0].compressed_size, 64 * 1024);
    assert_eq!(read_zip_entry_bounded(&hostile, &entries[0], 4096), None);
  }

  #[test]
  fn truncated_zip_is_malformed() {
    let err = detect_document(b"PK\x03\x04garbage", None, &limits()).unwrap_err();
    assert_eq!(err, DocumentParseError::malformed());
  }

  #[test]
  fn zip_limits_refuse_before_classification() {
    // Entry-count ceiling with a small override.
    let many: Vec<(String, Vec<u8>)> = (0..50).map(|i| (format!("e{i}.txt"), Vec::new())).collect();
    let refs: Vec<(&str, &[u8])> = many.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
    let zip = build_zip(&refs);
    let mut small = limits();
    small.max_zip_entries = 10;
    let err = detect_document(&zip, None, &small).unwrap_err();
    assert_eq!(
      err.refusal_detail(),
      Some(RefusalDetail::LimitExceeded)
    );

    // Decompressed-size ceiling: one 2 MiB stored entry, 1 MiB cap.
    let big = vec![b'A'; 2 * 1024 * 1024];
    let zip = build_zip(&[("word/document.xml", &big)]);
    let mut small = limits();
    small.max_uncompressed_bytes = 1024 * 1024;
    let err = detect_document(&zip, None, &small).unwrap_err();
    assert_eq!(
      err.refusal_detail(),
      Some(RefusalDetail::LimitExceeded)
    );
  }
}
