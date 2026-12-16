//! Byte-first document detection — port of Bun's
//! `src/server/ingest/detect-upload.ts` + `src/server/attachments/
//! document-detect.ts` classification half.
//!
//! Bun asks `file-type` for the container format and hands officeparser a
//! hint; this port classifies structurally instead (ZIP central directory,
//! `[Content_Types].xml`, ODF/EPUB `mimetype` entry, CFB directory stream
//! names) because the bytes — not a library's opinion — are the authority
//! either way. Outcomes and refusal codes are identical for well-formed
//! inputs; the one documented divergence is a corrupt CFB whose directory
//! is unreadable (Bun's parser probe can still answer password_protected
//! there; see `classify_cfb`).
//!
//! Resource limits are enforced here, before any parser runs: the ZIP
//! central directory is scanned in memory (entry count + declared
//! uncompressed sizes) and refused when it crosses Bun's ceilings. Nothing
//! is extracted to disk.

use crate::documents::trait_api::{
  utf16_len, DocumentFormat, DocumentParseError, ParseLimits,
};
use std::collections::HashSet;
use std::io::Read as _;

// ---------------------------------------------------------------------------
// Public result
// ---------------------------------------------------------------------------

/// What detection decided. Mirrors Bun's `DetectedUpload` document variants
/// (`detect-upload.ts:57-86`) minus the retained AST (adapters re-derive
/// what they need from the bytes under the worker's hard deadline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectedDocument {
  /// Bytes identify a container format; a parser should run.
  Container { format: DocumentFormat },
  /// Legacy binary Office (CFB): stored view-only, no extraction.
  LegacyDocument { format: DocumentFormat },
  /// Signature-less text (txt/md/html/csv) identified by the reported type.
  SignaturelessText {
    format: DocumentFormat,
    raw_text: String,
    truncated: bool,
  },
}

/// Classify an upload's bytes. `reported_type` is consulted only where Bun
/// consults it: as a hint for signature-less formats (and TEX), and as a
/// container hint for ZIPs structural detection cannot name.
pub fn detect_document(
  bytes: &[u8],
  reported_type: Option<&str>,
  limits: &ParseLimits,
) -> Result<DetectedDocument, DocumentParseError> {
  if bytes.is_empty() {
    return Err(DocumentParseError::Empty);
  }
  if bytes.len() as u64 > limits.max_input_bytes {
    return Err(DocumentParseError::limit_exceeded());
  }

  // OLE/CFB is ambiguous and decided first, exactly as in Bun
  // (detect-upload.ts:170-176).
  if is_cfb(bytes) {
    return classify_cfb(bytes).map(|format| DetectedDocument::LegacyDocument { format });
  }

  if looks_like_pdf(bytes) {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Pdf,
    });
  }

  if looks_like_zip(bytes) {
    return detect_zip(bytes, reported_type, limits);
  }

  if looks_like_rtf(bytes) {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Rtf,
    });
  }

  // TEX has no magic number: Bun hints the parser from the reported type,
  // gated on plausible text (document-detect.ts:468-478).
  if let Some(format) = reported_type.and_then(DocumentFormat::from_mime) {
    if format == DocumentFormat::Tex && looks_like_text(bytes) {
      return Ok(DetectedDocument::Container { format });
    }
  }

  // Signature-less branch: only now may the reported type decide, and only
  // for formats the allowlist marks signature-less (detect-upload.ts:204-222).
  let signatureless = reported_type
    .and_then(DocumentFormat::signatureless_for_mime)
    .ok_or(DocumentParseError::UnsupportedType)?;
  if !looks_like_text(bytes) {
    return Err(DocumentParseError::UnsupportedType);
  }
  let raw_text = decode_text(bytes);
  let truncated = utf16_len(&raw_text) > limits.max_text_source_chars;
  Ok(DetectedDocument::SignaturelessText {
    format: signatureless,
    raw_text,
    truncated,
  })
}

// ---------------------------------------------------------------------------
// Magic checks (Bun looksLikeAContainer, document-detect.ts:147-152)
// ---------------------------------------------------------------------------

fn looks_like_zip(bytes: &[u8]) -> bool {
  bytes.len() >= 4 && bytes[0] == 0x50 && bytes[1] == 0x4b && bytes[2] == 0x03 && bytes[3] == 0x04
}

fn looks_like_pdf(bytes: &[u8]) -> bool {
  bytes.len() >= 4 && bytes[0] == 0x25 && bytes[1] == 0x50 && bytes[2] == 0x44 && bytes[3] == 0x46
}

fn looks_like_rtf(bytes: &[u8]) -> bool {
  bytes.len() >= 5 && &bytes[0..5] == b"{\\rtf"
}

const CFB_SIGNATURE: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

fn is_cfb(bytes: &[u8]) -> bool {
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
/// fallback so text is never lost.
pub fn decode_text(bytes: &[u8]) -> String {
  if bytes.len() >= 3 && bytes[0] == 0xef && bytes[1] == 0xbb && bytes[2] == 0xbf {
    return String::from_utf8_lossy(&bytes[3..]).into_owned();
  }
  if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
    return decode_utf16(&bytes[2..], true);
  }
  if bytes.len() >= 2 && bytes[0] == 0xfe && bytes[1] == 0xff {
    return decode_utf16(&bytes[2..], false);
  }
  match std::str::from_utf8(bytes) {
    Ok(text) => text.to_string(),
    Err(_) => encoding_rs::WINDOWS_1252.decode(bytes).0.into_owned(),
  }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
  let units: Vec<u16> = bytes
    .chunks_exact(2)
    .map(|pair| {
      if little_endian {
        u16::from_le_bytes([pair[0], pair[1]])
      } else {
        u16::from_be_bytes([pair[0], pair[1]])
      }
    })
    .collect();
  String::from_utf16_lossy(&units)
}

// ---------------------------------------------------------------------------
// ZIP: central-directory scan + bounded classification reads
// ---------------------------------------------------------------------------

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
const MIMETYPE_READ_CAP: usize = 4096;
const CONTENT_TYPES_READ_CAP: usize = 1024 * 1024;

fn u16le(bytes: &[u8], offset: usize) -> Option<u16> {
  bytes
    .get(offset..offset + 2)
    .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32le(bytes: &[u8], offset: usize) -> Option<u32> {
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
fn read_zip_entry_bounded(bytes: &[u8], entry: &ZipEntryInfo, cap: usize) -> Option<Vec<u8>> {
  if entry.uncompressed_size as usize > cap {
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

fn detect_zip(
  bytes: &[u8],
  reported_type: Option<&str>,
  limits: &ParseLimits,
) -> Result<DetectedDocument, DocumentParseError> {
  // Limits first: a bomb is refused before classification, exactly as the
  // parser-side ceilings refuse it in Bun (document-detect.ts:242-246).
  let entries = scan_zip_central_directory(bytes, limits)?;

  // ODF/EPUB carry their identity in the `mimetype` entry.
  if let Some(mimetype_entry) = entries.iter().find(|e| e.name == "mimetype") {
    if let Some(raw) = read_zip_entry_bounded(bytes, mimetype_entry, MIMETYPE_READ_CAP) {
      let mime = String::from_utf8_lossy(&raw)
        .trim()
        .trim_end_matches('\0')
        .trim()
        .to_string();
      let format = match mime.as_str() {
        "application/vnd.oasis.opendocument.text" => Some(DocumentFormat::Odt),
        "application/vnd.oasis.opendocument.presentation" => Some(DocumentFormat::Odp),
        "application/vnd.oasis.opendocument.spreadsheet" => Some(DocumentFormat::Ods),
        "application/vnd.oasis.opendocument.graphics" => Some(DocumentFormat::Odg),
        "application/epub+zip" => Some(DocumentFormat::Epub),
        _ => None,
      };
      if let Some(format) = format {
        return Ok(DetectedDocument::Container { format });
      }
    }
  }

  // OOXML carries its identity in [Content_Types].xml.
  if let Some(ct_entry) = entries.iter().find(|e| e.name == "[Content_Types].xml") {
    if let Some(raw) = read_zip_entry_bounded(bytes, ct_entry, CONTENT_TYPES_READ_CAP) {
      let text = String::from_utf8_lossy(&raw);
      if let Some(format) = ooxml_format_from_content_types(&text) {
        return Ok(DetectedDocument::Container { format });
      }
    }
  }

  // Structural fallback on well-known part names.
  let has = |name: &str| entries.iter().any(|e| e.name == name);
  if has("word/document.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Docx,
    });
  }
  if has("xl/workbook.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Xlsx,
    });
  }
  if has("ppt/presentation.xml") {
    return Ok(DetectedDocument::Container {
      format: DocumentFormat::Pptx,
    });
  }

  // Bun's reported-type hint for containers file-type could not name
  // (document-detect.ts:468-478): a non-signature-less reported format plus
  // container magic (already established) classifies the bytes; the parser
  // then refuses malformed content as extract_failed/malformed.
  if let Some(format) = reported_type.and_then(DocumentFormat::from_mime) {
    if !format.signatureless() {
      return Ok(DetectedDocument::Container { format });
    }
  }

  // A ZIP that is none of the above: Bun's parser throws, the magic check
  // (document-detect.ts:312) makes it a recognised-container refusal, not
  // unsupported_type.
  Err(DocumentParseError::malformed())
}

fn ooxml_format_from_content_types(text: &str) -> Option<DocumentFormat> {
  // Most specific first; the strings are mutually exclusive in practice.
  const TABLE: &[(&str, DocumentFormat)] = &[
    (
      "application/vnd.ms-word.document.macroEnabled.main",
      DocumentFormat::Docm,
    ),
    (
      "application/vnd.ms-word.template.macroEnabled.main",
      DocumentFormat::Dotm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main",
      DocumentFormat::Docx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main",
      DocumentFormat::Dotx,
    ),
    (
      "application/vnd.ms-excel.sheet.macroEnabled.main",
      DocumentFormat::Xlsm,
    ),
    (
      "application/vnd.ms-excel.template.macroEnabled.main",
      DocumentFormat::Xltm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main",
      DocumentFormat::Xlsx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main",
      DocumentFormat::Xltx,
    ),
    (
      "application/vnd.ms-powerpoint.presentation.macroEnabled.main",
      DocumentFormat::Pptm,
    ),
    (
      "application/vnd.ms-powerpoint.template.macroEnabled.main",
      DocumentFormat::Potm,
    ),
    (
      "application/vnd.ms-powerpoint.slideshow.macroEnabled.main",
      DocumentFormat::Ppsm,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.presentation.main",
      DocumentFormat::Pptx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.template.main",
      DocumentFormat::Potx,
    ),
    (
      "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main",
      DocumentFormat::Ppsx,
    ),
  ];
  TABLE
    .iter()
    .find(|(needle, _)| text.contains(needle))
    .map(|(_, format)| *format)
}

// ---------------------------------------------------------------------------
// CFB directory classification — port of cfb-directory.ts
// ---------------------------------------------------------------------------

const CFB_ENDOFCHAIN: u32 = 0xffff_fffe;
const CFB_FREESECT: u32 = 0xffff_ffff;
const CFB_HEADER_BYTES: usize = 512;
const CFB_DIRECTORY_ENTRY_BYTES: usize = 128;
const CFB_MAX_DIRECTORY_ENTRIES: usize = 2048;
const CFB_NAME_FIELD_BYTES: usize = 64;
const CFB_ENTRY_TYPE_STREAM: u8 = 2;
const CFB_ENTRY_TYPE_EMPTY: u8 = 0;

/// Stream names in a CFB container's directory, or `None` when the bytes
/// are not a well-formed CFB container within the bounds. Faithful port of
/// `readCfbStreamNames` (`cfb-directory.ts:46-163`): header validation,
/// DIFAT chain walk, FAT chain with visited sets, name clamping, every
/// table capped by the file's own sector count. No stream bytes are read.
pub fn read_cfb_stream_names(bytes: &[u8]) -> Option<HashSet<String>> {
  if bytes.len() < CFB_HEADER_BYTES {
    return None;
  }
  if bytes[0..8] != CFB_SIGNATURE {
    return None;
  }
  let u16_at = |offset: usize| -> Option<u16> { u16le(bytes, offset) };
  let u32_at = |offset: usize| -> Option<u32> { u32le(bytes, offset) };

  let major_version = u16_at(26)?;
  if major_version != 3 && major_version != 4 {
    return None;
  }
  let sector_shift = u16_at(30)?;
  if sector_shift != 9 && sector_shift != 12 {
    return None;
  }
  let sector_size = 1usize << sector_shift;
  let max_sectors = bytes.len().div_ceil(sector_size) + 1;
  let sector_offset = |sector: u32| (sector as usize + 1) * sector_size;
  let sector_in_file = |sector: u32| -> bool {
    (sector as usize) < max_sectors
      && sector_offset(sector) + sector_size <= bytes.len()
  };

  let declared_fat_sectors = u32_at(44)?;
  if declared_fat_sectors == 0 && u32_at(76)? == CFB_FREESECT {
    return None;
  }
  if declared_fat_sectors as usize > max_sectors {
    return None;
  }
  let first_directory_sector = u32_at(48)?;
  if first_directory_sector == CFB_ENDOFCHAIN || first_directory_sector == CFB_FREESECT {
    return None;
  }
  if !sector_in_file(first_directory_sector) {
    return None;
  }

  // DIFAT: FAT sector locations — 109 in the header, then chained sectors.
  let mut difat: Vec<u32> = Vec::new();
  for i in 0..109 {
    let sector = u32_at(76 + i * 4)?;
    if sector == CFB_FREESECT || sector == CFB_ENDOFCHAIN {
      continue;
    }
    if !sector_in_file(sector) {
      return None;
    }
    difat.push(sector);
  }
  let per_difat = sector_size / 4 - 1;
  let mut seen_difat: HashSet<u32> = HashSet::new();
  let mut difat_sector = u32_at(68)?;
  while difat_sector != CFB_ENDOFCHAIN && difat_sector != CFB_FREESECT {
    if seen_difat.contains(&difat_sector) {
      return None;
    }
    if !sector_in_file(difat_sector) {
      return None;
    }
    seen_difat.insert(difat_sector);
    let base = sector_offset(difat_sector);
    for i in 0..per_difat {
      let sector = u32_at(base + i * 4)?;
      if sector == CFB_FREESECT || sector == CFB_ENDOFCHAIN {
        continue;
      }
      if !sector_in_file(sector) {
        return None;
      }
      difat.push(sector);
      if difat.len() > max_sectors {
        return None;
      }
    }
    difat_sector = u32_at(base + per_difat * 4)?;
  }

  // FAT: concatenated sector-chain table.
  let mut fat: Vec<u32> = Vec::new();
  for &fat_sector in &difat {
    let base = sector_offset(fat_sector);
    for i in 0..sector_size / 4 {
      fat.push(u32_at(base + i * 4)?);
    }
  }

  // Directory: follow the FAT chain from the first directory sector.
  let mut names: HashSet<String> = HashSet::new();
  let mut seen_sectors: HashSet<u32> = HashSet::new();
  let mut entry_count = 0usize;
  let mut sector = first_directory_sector;
  while sector != CFB_ENDOFCHAIN && sector != CFB_FREESECT {
    if seen_sectors.contains(&sector) {
      return None;
    }
    if !sector_in_file(sector) {
      return None;
    }
    seen_sectors.insert(sector);
    let base = sector_offset(sector);
    let mut off = base;
    while off + CFB_DIRECTORY_ENTRY_BYTES <= base + sector_size {
      let entry_type = *bytes.get(off + 66)?;
      if entry_type != CFB_ENTRY_TYPE_EMPTY {
        entry_count += 1;
        if entry_count > CFB_MAX_DIRECTORY_ENTRIES {
          return None;
        }
        if entry_type == CFB_ENTRY_TYPE_STREAM {
          let name_len = (u16_at(off + 64)? as usize).min(CFB_NAME_FIELD_BYTES);
          let mut units: Vec<u16> = Vec::new();
          let mut i = 0usize;
          while i + 1 < name_len {
            let code = u16_at(off + i)?;
            if code == 0 {
              break;
            }
            units.push(code);
            i += 2;
          }
          if !units.is_empty() {
            names.insert(String::from_utf16_lossy(&units));
          }
        }
      }
      off += CFB_DIRECTORY_ENTRY_BYTES;
    }
    let next = *fat.get(sector as usize)?;
    sector = next;
  }
  Some(names)
}

/// Classify a CFB container by its directory stream names — the outcome
/// half of Bun's `classifyCfbContainer` (`document-detect.ts:419-453`).
/// Bun first probes officeparser for PASSWORD_REQUIRED; the stream-name
/// backstop there (`EncryptionInfo`/`EncryptedPackage`) is the same test
/// applied here directly, so well-formed inputs classify identically. A
/// corrupt CFB with an unreadable directory answers `legacy_office` here
/// where Bun's probe might still answer `password_protected` — both refuse
/// the file; only the code differs (documented divergence).
fn classify_cfb(bytes: &[u8]) -> Result<DocumentFormat, DocumentParseError> {
  let names = read_cfb_stream_names(bytes).ok_or(DocumentParseError::LegacyOffice)?;
  if names.contains("EncryptionInfo") || names.contains("EncryptedPackage") {
    return Err(DocumentParseError::PasswordProtected);
  }
  // LEGACY_STREAM_FORMATS order (document-detect.ts:395-400): first match wins.
  if names.contains("WordDocument") {
    return Ok(DocumentFormat::Doc);
  }
  if names.contains("Workbook") || names.contains("Book") {
    return Ok(DocumentFormat::Xls);
  }
  if names.contains("PowerPoint Document") {
    return Ok(DocumentFormat::Ppt);
  }
  Err(DocumentParseError::LegacyOffice)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::documents::trait_api::RefusalDetail;

  fn limits() -> ParseLimits {
    ParseLimits::default()
  }

  // --- synthetic ZIP builder (stored entries, correct central directory) ---

  fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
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

  const CONTENT_TYPES_DOCX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>";
  const CONTENT_TYPES_XLSX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/></Types>";
  const CONTENT_TYPES_PPTX: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/></Types>";
  const CONTENT_TYPES_DOCM: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.ms-word.document.macroEnabled.main+xml\"/></Types>";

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
  fn detects_ooxml_variants_from_content_types() {
    let docx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_DOCX),
      ("word/document.xml", b"<w:document/>"),
    ]);
    assert_eq!(
      detect_document(&docx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Docx
      }
    );
    let xlsx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_XLSX),
      ("xl/workbook.xml", b"<workbook/>"),
    ]);
    assert_eq!(
      detect_document(&xlsx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Xlsx
      }
    );
    let pptx = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_PPTX),
      ("ppt/presentation.xml", b"<p:presentation/>"),
    ]);
    assert_eq!(
      detect_document(&pptx, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Pptx
      }
    );
    let docm = build_zip(&[
      ("[Content_Types].xml", CONTENT_TYPES_DOCM),
      ("word/document.xml", b"<w:document/>"),
    ]);
    assert_eq!(
      detect_document(&docm, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Docm
      }
    );
  }

  #[test]
  fn detects_every_ooxml_variant_label_not_just_dispatch() {
    // Exact label per content type: a docm must not be reported as docx and
    // an xlsm must not be reported as xlsx (the macro bit changes the stored
    // format), for documents, templates and slideshows alike.
    let cases: &[(&str, DocumentFormat)] = &[
      ("application/vnd.ms-word.document.macroEnabled.main+xml", DocumentFormat::Docm),
      ("application/vnd.ms-word.template.macroEnabled.main+xml", DocumentFormat::Dotm),
      ("application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml", DocumentFormat::Docx),
      ("application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml", DocumentFormat::Dotx),
      ("application/vnd.ms-excel.sheet.macroEnabled.main+xml", DocumentFormat::Xlsm),
      ("application/vnd.ms-excel.template.macroEnabled.main+xml", DocumentFormat::Xltm),
      ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", DocumentFormat::Xlsx),
      ("application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml", DocumentFormat::Xltx),
      ("application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml", DocumentFormat::Pptm),
      ("application/vnd.ms-powerpoint.template.macroEnabled.main+xml", DocumentFormat::Potm),
      ("application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml", DocumentFormat::Ppsm),
      ("application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml", DocumentFormat::Pptx),
      ("application/vnd.openxmlformats-officedocument.presentationml.template.main+xml", DocumentFormat::Potx),
      ("application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml", DocumentFormat::Ppsx),
    ];
    for (content_type, expected) in cases {
      let xml = format!(
        "<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Override PartName=\"/doc.xml\" ContentType=\"{content_type}\"/></Types>"
      );
      let zip = build_zip(&[("[Content_Types].xml", xml.as_bytes())]);
      assert_eq!(
        detect_document(&zip, None, &limits()).unwrap(),
        DetectedDocument::Container { format: *expected },
        "{content_type}"
      );
    }
  }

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
  fn detects_odf_and_epub_from_mimetype_entry() {
    let odt = build_zip(&[
      ("mimetype", b"application/vnd.oasis.opendocument.text"),
      ("content.xml", b"<office:document-content/>"),
    ]);
    assert_eq!(
      detect_document(&odt, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Odt
      }
    );
    let epub = build_zip(&[
      ("mimetype", b"application/epub+zip"),
      ("META-INF/container.xml", b"<container/>"),
    ]);
    assert_eq!(
      detect_document(&epub, None, &limits()).unwrap(),
      DetectedDocument::Container {
        format: DocumentFormat::Epub
      }
    );
  }

  #[test]
  fn generic_zip_without_hint_is_malformed_not_unsupported() {
    let zip = build_zip(&[("hello.txt", b"hi")]);
    let err = detect_document(&zip, Some("application/zip"), &limits()).unwrap_err();
    assert_eq!(err, DocumentParseError::malformed());
    // With a container hint from the reported type, Bun classifies it as
    // that container and lets the parser refuse the content.
    let detected = detect_document(
      &zip,
      Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
      &limits(),
    )
    .unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Docx
      }
    );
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
    let err = detect_document(&[0u8, 1, 2, 3, 4, 5], Some("application/x-tex"), &limits())
      .unwrap_err();
    assert_eq!(err, DocumentParseError::UnsupportedType);
  }

  #[test]
  fn signatureless_text_requires_reported_type_and_plausible_text() {
    let detected = detect_document(b"hello\nworld\n", Some("text/plain"), &limits()).unwrap();
    match detected {
      DetectedDocument::SignaturelessText {
        format,
        raw_text,
        truncated,
      } => {
        assert_eq!(format, DocumentFormat::Txt);
        assert_eq!(raw_text, "hello\nworld\n");
        assert!(!truncated);
      }
      other => panic!("expected signatureless text, got {other:?}"),
    }
    // No reported type -> unsupported (bytes alone cannot name txt).
    assert_eq!(
      detect_document(b"hello\n", None, &limits()).unwrap_err(),
      DocumentParseError::UnsupportedType
    );
    // Binary bytes with a text reported type -> unsupported.
    assert_eq!(
      detect_document(&[0u8, 159, 146, 150, 0, 1], Some("text/plain"), &limits()).unwrap_err(),
      DocumentParseError::UnsupportedType
    );
    // A PDF renamed .txt is still a PDF (bytes outrank the reported type).
    let detected = detect_document(b"%PDF-1.4 x", Some("text/plain"), &limits()).unwrap();
    assert_eq!(
      detected,
      DetectedDocument::Container {
        format: DocumentFormat::Pdf
      }
    );
  }

  #[test]
  fn empty_and_oversized_inputs_refuse() {
    assert_eq!(
      detect_document(b"", Some("text/plain"), &limits()).unwrap_err(),
      DocumentParseError::Empty
    );
    let mut small = limits();
    small.max_input_bytes = 4;
    let err = detect_document(b"12345", Some("text/plain"), &small).unwrap_err();
    assert_eq!(err.refusal_detail(), Some(RefusalDetail::LimitExceeded));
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
    le.extend_from_slice("hé".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<_>>().as_slice());
    assert_eq!(decode_text(&le), "hé");
    // 0x93/0x94 are curly quotes in Windows-1252, invalid UTF-8 alone.
    assert_eq!(decode_text(&[0x93, b'a', 0x94]), "\u{201C}a\u{201D}");
  }

  // --- synthetic CFB builder (mirrors the corpus generator) ---

  fn build_cfb(stream_names: &[&str]) -> Vec<u8> {
    let sector = 512usize;
    let mut header = vec![0u8; sector];
    header[0..8].copy_from_slice(&CFB_SIGNATURE);
    let put16 = |buf: &mut [u8], at: usize, v: u16| buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |buf: &mut [u8], at: usize, v: u32| buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put16(&mut header, 24, 0x003e);
    put16(&mut header, 26, 3);
    put16(&mut header, 28, 0xfffe);
    put16(&mut header, 30, 9);
    put16(&mut header, 32, 6);
    put32(&mut header, 44, 1);
    put32(&mut header, 48, 0);
    put32(&mut header, 56, 4096);
    put32(&mut header, 60, 0xffff_fffe);
    put32(&mut header, 68, 0xffff_fffe);
    put32(&mut header, 76, 1);
    for i in 1..109 {
      put32(&mut header, 76 + i * 4, 0xffff_ffff);
    }
    let entry = |name: &str, obj_type: u8| -> Vec<u8> {
      let mut e = vec![0u8; 128];
      let mut encoded: Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
      encoded.extend_from_slice(&[0, 0]);
      e[0..encoded.len()].copy_from_slice(&encoded);
      e[64..66].copy_from_slice(&(encoded.len() as u16).to_le_bytes());
      e[66] = obj_type;
      e[67] = 1;
      e[68..72].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
      e[72..76].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
      e[76..80].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
      e[116..120].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
      e
    };
    let mut entries = vec![entry("Root Entry", 5)];
    for name in stream_names {
      entries.push(entry(name, 2));
    }
    while entries.len() < 4 {
      entries.push(vec![0u8; 128]);
    }
    let mut fat = vec![0u8; sector];
    fat[0..4].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
    fat[4..8].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
    for i in 2..sector / 4 {
      fat[i * 4..i * 4 + 4].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
    }
    let mut out = header;
    out.extend_from_slice(&entries.concat());
    out.extend_from_slice(&fat);
    out
  }

  #[test]
  fn cfb_classifies_legacy_and_encrypted() {
    let doc = build_cfb(&["WordDocument"]);
    assert_eq!(
      detect_document(&doc, None, &limits()).unwrap(),
      DetectedDocument::LegacyDocument {
        format: DocumentFormat::Doc
      }
    );
    let xls = build_cfb(&["Workbook"]);
    assert_eq!(
      detect_document(&xls, None, &limits()).unwrap(),
      DetectedDocument::LegacyDocument {
        format: DocumentFormat::Xls
      }
    );
    let ppt = build_cfb(&["PowerPoint Document"]);
    assert_eq!(
      detect_document(&ppt, None, &limits()).unwrap(),
      DetectedDocument::LegacyDocument {
        format: DocumentFormat::Ppt
      }
    );
    let encrypted = build_cfb(&["EncryptionInfo", "EncryptedPackage"]);
    assert_eq!(
      detect_document(&encrypted, None, &limits()).unwrap_err(),
      DocumentParseError::PasswordProtected
    );
    // Truncated CFB: directory unreadable -> legacy_office.
    let truncated = &build_cfb(&["WordDocument"])[..700];
    assert_eq!(
      detect_document(truncated, None, &limits()).unwrap_err(),
      DocumentParseError::LegacyOffice
    );
    // CFB with no known streams -> legacy_office.
    let unknown = build_cfb(&["SomethingElse"]);
    assert_eq!(
      detect_document(&unknown, None, &limits()).unwrap_err(),
      DocumentParseError::LegacyOffice
    );
  }
}
