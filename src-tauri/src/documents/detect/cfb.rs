//! CFB directory classification — port of `cfb-directory.ts`.

use crate::documents::trait_api::{DocumentFormat, DocumentParseError};
use std::collections::HashSet;

use super::magic::CFB_SIGNATURE;
use super::zip::{u16le, u32le};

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
    (sector as usize) < max_sectors && sector_offset(sector) + sector_size <= bytes.len()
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

  // FAT entries are read on demand: materialising the whole table for a
  // huge declared FAT is avoidable because the directory walk only asks for
  // a handful of sectors. Entry `sector` lives in FAT sector
  // `sector / entries_per_sector`, at slot `sector % entries_per_sector`.
  let fat_entries_per_sector = sector_size / 4;
  let fat_entry = |sector: u32| -> Option<u32> {
    let sector = sector as usize;
    let fat_sector = *difat.get(sector / fat_entries_per_sector)?;
    u32_at(sector_offset(fat_sector) + (sector % fat_entries_per_sector) * 4)
  };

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
    sector = fat_entry(sector)?;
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
pub(super) fn classify_cfb(bytes: &[u8]) -> Result<DocumentFormat, DocumentParseError> {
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
  use super::super::detect_document;
  use super::super::DetectedDocument;
  use super::*;
  use crate::documents::trait_api::ParseLimits;

  fn limits() -> ParseLimits {
    ParseLimits::default()
  }

  // --- synthetic CFB builder (mirrors the corpus generator) ---

  fn build_cfb(stream_names: &[&str]) -> Vec<u8> {
    let sector = 512usize;
    let mut header = vec![0u8; sector];
    header[0..8].copy_from_slice(&CFB_SIGNATURE);
    let put16 =
      |buf: &mut [u8], at: usize, v: u16| buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 =
      |buf: &mut [u8], at: usize, v: u32| buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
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

  /// A CFB whose directory chain is 129 sectors long, so the FAT entry for
  /// the last directory sector lives in the *second* FAT sector. Reading the
  /// stream name proves FAT entries are fetched on demand, not from a
  /// materialised (first-sector-only) copy.
  fn build_cfb_with_long_directory_chain() -> Vec<u8> {
    let sector = 512usize;
    let directory_sectors = 129usize;
    let fat_sectors = directory_sectors.div_ceil(sector / 4);
    let mut header = vec![0u8; sector];
    header[0..8].copy_from_slice(&CFB_SIGNATURE);
    let put16 =
      |buf: &mut [u8], at: usize, v: u16| buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 =
      |buf: &mut [u8], at: usize, v: u32| buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put16(&mut header, 24, 0x003e);
    put16(&mut header, 26, 3);
    put16(&mut header, 28, 0xfffe);
    put16(&mut header, 30, 9);
    put16(&mut header, 32, 6);
    put32(&mut header, 44, fat_sectors as u32);
    put32(&mut header, 48, 0);
    put32(&mut header, 56, 4096);
    put32(&mut header, 60, 0xffff_fffe);
    put32(&mut header, 68, 0xffff_fffe);
    for i in 0..109 {
      put32(&mut header, 76 + i * 4, 0xffff_ffff);
    }
    for i in 0..fat_sectors {
      put32(&mut header, 76 + i * 4, (directory_sectors + i) as u32);
    }

    let mut directory = vec![0u8; directory_sectors * sector];
    let mut entry = vec![0u8; 128];
    let mut encoded: Vec<u8> = "WordDocument"
      .encode_utf16()
      .flat_map(|u| u.to_le_bytes())
      .collect();
    encoded.extend_from_slice(&[0, 0]);
    entry[0..encoded.len()].copy_from_slice(&encoded);
    entry[64..66].copy_from_slice(&(encoded.len() as u16).to_le_bytes());
    entry[66] = 2;
    entry[67] = 1;
    entry[116..120].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
    directory[0..128].copy_from_slice(&entry);

    let mut fat = vec![0u8; fat_sectors * sector];
    for i in 0..directory_sectors - 1 {
      fat[i * 4..i * 4 + 4].copy_from_slice(&((i as u32) + 1).to_le_bytes());
    }
    fat[(directory_sectors - 1) * 4..directory_sectors * 4]
      .copy_from_slice(&0xffff_fffeu32.to_le_bytes());

    let mut out = header;
    out.extend_from_slice(&directory);
    out.extend_from_slice(&fat);
    out
  }

  #[test]
  fn fat_entries_are_read_on_demand_across_fat_sectors() {
    let cfb = build_cfb_with_long_directory_chain();
    let names = read_cfb_stream_names(&cfb).expect("129-sector directory chain readable");
    assert!(names.contains("WordDocument"), "{names:?}");
    assert_eq!(
      detect_document(&cfb, None, &limits()).unwrap(),
      DetectedDocument::LegacyDocument {
        format: DocumentFormat::Doc
      }
    );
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
