//! Image and media detection (port of attachments/image-detect.ts + shared
//! allowlist).

use crate::features::import::models::{
    accepted_image_format_for, accepted_media_format_for, AcceptedImageFormat, AcceptedMediaFormat,
};

const SVG_SNIFF_BYTES: usize = 1024;

/// Whether the leading bytes are an SVG document (`looksLikeSvg`).
pub fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(SVG_SNIFF_BYTES)];
    if head.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    let rest = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let lower = rest.to_lowercase();
    let Some(index) = lower.find("<svg") else {
        return false;
    };
    let after = lower[index + 4..].chars().next();
    matches!(after, Some(c) if c.is_whitespace() || c == '/' || c == '>')
}

fn u16be(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn u16le(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32be(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn u32le(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

pub(super) const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// A PNG is accepted only when the signature is followed by a well-formed
/// chunk sequence: a 13-byte `IHDR` first and an `IEND` terminator, with every
/// chunk length inside the buffer and a bounded chunk count. This is the
/// structural check `file-type` performs; a bare signature is not enough.
pub(super) fn png_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 8 + 12 + 13 + 12 || bytes[..8] != PNG_SIGNATURE {
        return false;
    }
    let mut at = 8usize;
    let mut chunks = 0usize;
    let mut first = true;
    while chunks < 10_000 {
        let Some(length) = u32be(bytes, at).map(|v| v as usize) else {
            return false;
        };
        let Some(kind) = bytes.get(at + 4..at + 8) else {
            return false;
        };
        let end = match at.checked_add(12).and_then(|v| v.checked_add(length)) {
            Some(end) if end <= bytes.len() => end,
            _ => return false,
        };
        if first {
            if kind != b"IHDR" || length != 13 {
                return false;
            }
            first = false;
        }
        if kind == b"IEND" {
            return length == 0;
        }
        at = end;
        chunks += 1;
    }
    false
}

pub(super) fn png_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    if bytes.len() < 8 + 8 + 8 {
        return (None, None);
    }
    let width = u32be(bytes, 16).map(u64::from);
    let height = u32be(bytes, 20).map(u64::from);
    (width, height)
}

fn gif_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 13 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
}

fn gif_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    (
        u16le(bytes, 6).map(u64::from),
        u16le(bytes, 8).map(u64::from),
    )
}

fn jpeg_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
}

fn jpeg_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let mut at = 2usize;
    while at + 4 <= bytes.len() {
        if bytes[at] != 0xFF {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        // Standalone markers carry no length.
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            at += 2;
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let Some(length) = u16be(bytes, at + 2).map(usize::from) else {
            break;
        };
        let is_sof = matches!(marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof {
            let height = u16be(bytes, at + 5).map(u64::from);
            let width = u16be(bytes, at + 7).map(u64::from);
            return (width, height);
        }
        at = at.saturating_add(2 + length);
    }
    (None, None)
}

fn webp_valid(bytes: &[u8]) -> bool {
    bytes.len() >= 16 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn webp_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let mut at = 12usize;
    while at + 8 <= bytes.len() {
        let Some(kind) = bytes.get(at..at + 4) else {
            break;
        };
        let Some(size) = u32le(bytes, at + 4).map(|v| v as usize) else {
            break;
        };
        let data = at + 8;
        match kind {
            b"VP8X" => {
                let width = bytes.get(data + 4..data + 7).map(|s| {
                    u64::from(s[0]) | (u64::from(s[1]) << 8) | (u64::from(s[2]) << 16)
                });
                let height = bytes.get(data + 7..data + 10).map(|s| {
                    u64::from(s[0]) | (u64::from(s[1]) << 8) | (u64::from(s[2]) << 16)
                });
                return (
                    width.map(|w| w + 1),
                    height.map(|h| h + 1),
                );
            }
            b"VP8 " => {
                if bytes.get(data + 3..data + 6) == Some(&[0x9d, 0x01, 0x2a]) {
                    let width = u16le(bytes, data + 6).map(|v| u64::from(v & 0x3fff));
                    let height = u16le(bytes, data + 8).map(|v| u64::from(v & 0x3fff));
                    return (width, height);
                }
            }
            b"VP8L" => {
                if bytes.get(data) == Some(&0x2f) {
                    let bits = u32le(bytes, data + 1).unwrap_or(0);
                    let width = u64::from(bits & 0x3fff) + 1;
                    let height = u64::from((bits >> 14) & 0x3fff) + 1;
                    return (Some(width), Some(height));
                }
            }
            _ => {}
        }
        at = match at.checked_add(8 + size + (size & 1)) {
            Some(next) if next > at => next,
            _ => break,
        };
    }
    (None, None)
}

fn avif_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let major = &bytes[8..12];
    if major == b"avif" || major == b"avis" {
        return true;
    }
    let Some(size) = u32be(bytes, 0).map(|v| v as usize) else {
        return false;
    };
    let end = size.min(bytes.len());
    let mut at = 16usize;
    while at + 4 <= end {
        let Some(brand) = bytes.get(at..at + 4) else {
            break;
        };
        if brand == b"avif" || brand == b"avis" {
            return true;
        }
        at += 4;
    }
    false
}

fn iso_bmff_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    // ispe box: size(4) type(4) version/flags(4) width(4) height(4).
    let limit = bytes.len().min(8 * 1024 * 1024);
    let mut at = 0usize;
    while at + 12 <= limit {
        if &bytes[at..at + 4] == b"ispe" {
            let width = u32be(bytes, at + 8).map(u64::from);
            let height = u32be(bytes, at + 12).map(u64::from);
            return (width, height);
        }
        at += 1;
    }
    (None, None)
}

fn bmp_valid(bytes: &[u8]) -> bool {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return false;
    }
    let dib = u32le(bytes, 14).unwrap_or(0);
    matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

fn bmp_dimensions(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    let width = bytes
        .get(18..22)
        .map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]).unsigned_abs() as u64);
    let height = bytes
        .get(22..26)
        .map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]).unsigned_abs() as u64);
    (width, height)
}

/// Structural image detection: the allowlist decides the recorded type, the
/// bytes provide the evidence. `None` means "not an accepted image".
pub fn detect_image_format(bytes: &[u8]) -> Option<AcceptedImageFormat> {
    if png_valid(bytes) {
        return accepted_image_format_for("image/png");
    }
    if jpeg_valid(bytes) {
        return accepted_image_format_for("image/jpeg");
    }
    if gif_valid(bytes) {
        return accepted_image_format_for("image/gif");
    }
    if webp_valid(bytes) {
        return accepted_image_format_for("image/webp");
    }
    if avif_valid(bytes) {
        return accepted_image_format_for("image/avif");
    }
    if bmp_valid(bytes) {
        return accepted_image_format_for("image/bmp");
    }
    None
}

/// Reads dimensions from headers only (`readDimensions`): an unreadable
/// header is not a rejection on its own.
pub fn read_dimensions(
    bytes: &[u8],
    format: AcceptedImageFormat,
) -> (Option<u64>, Option<u64>) {
    match format.mime {
        "image/png" => png_dimensions(bytes),
        "image/gif" => gif_dimensions(bytes),
        "image/jpeg" => jpeg_dimensions(bytes),
        "image/webp" => webp_dimensions(bytes),
        "image/avif" => iso_bmff_dimensions(bytes),
        "image/bmp" => bmp_dimensions(bytes),
        _ => (None, None),
    }
}

/// Pixel count, or `None` when either dimension is unknown
/// (`pixelCount`). Computed exactly (u128) so no declared dimension can
/// overflow into a small number.
pub fn pixel_count(width: Option<u64>, height: Option<u64>) -> Option<u128> {
    let width = width? as u128;
    let height = height? as u128;
    Some(width * height)
}

/// A 4-byte ISO-BMFF brand with trailing spaces/NULs trimmed, exactly as
/// `file-type` normalises `brandMajor` before its switch.
fn trim_brand(brand: &[u8]) -> &[u8] {
    let mut end = brand.len();
    while end > 0 && (brand[end - 1] == b' ' || brand[end - 1] == 0) {
        end -= 1;
    }
    &brand[..end]
}

/// `file-type`'s `ftyp` brand table, restricted to brands whose MIME is on the
/// media allowlist. Everything else it names (HEIC/HEIF `mif1|msf1|heic|heix|
/// hevc|hevx`, 3GP/3G2 `3g*`, JPEG-XL `jxl`, Canon `crx`, `M4V`, …) is refused
/// because `acceptedMediaFormatFor` would refuse its MIME too.
fn iso_ftyp_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let brand = trim_brand(&bytes[8..12]);
    match brand {
        // `file-type` reports `audio/x-m4a` for M4A; RTWiki's allowlist spells
        // the same family `audio/mp4`, so the M4A/M4B/F4A/F4B brands are
        // accepted as audio (the documented M4A improvement).
        b"M4A" | b"M4B" | b"F4A" | b"F4B" => Some("audio/mp4"),
        // QuickTime: `qt` from the ftyp brand (the `moov`/`mdat`/`wide`/`free`
        // variants are matched on offset 4 above, as `file-type` does).
        b"qt" => Some("video/quicktime"),
        b"mp4" | b"mp41" | b"mp42" | b"mp71" | b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5"
        | b"iso6" | b"iso8" | b"iso9" | b"avc1" | b"dash" | b"m4v" | b"M4V" | b"M4VH"
        | b"M4VP" | b"M4P" | b"F4V" | b"F4P" | b"msnv" | b"NDAS" | b"NDSC" | b"NDSH"
        | b"NDSM" | b"NDSP" | b"NDSS" | b"NDXC" | b"NDXH" | b"NDXM" | b"NDXP" | b"NDXW"
        | b"XAVC" => Some("video/mp4"),
        _ => None,
    }
}

/// Reads an EBML element id at `at`: ids keep their marker bit (0x4282 is the
/// DocType id as written in the file). Returns (id, width).
fn read_ebml_id(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let first = *bytes.get(at)?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if width > 4 {
        return None;
    }
    let mut value = u64::from(first);
    for index in 1..width {
        value = (value << 8) | u64::from(*bytes.get(at + index)?);
    }
    Some((value, width))
}

/// Reads an EBML size vint at `at`: the marker bit decides the width, the
/// value excludes it. Returns (size, width).
fn read_ebml_vint(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let first = *bytes.get(at)?;
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    if width > 8 {
        return None;
    }
    let mut value = u64::from(first) & (0xFF >> width);
    for index in 1..width {
        value = (value << 8) | u64::from(*bytes.get(at + index)?);
    }
    Some((value, width))
}

/// The EBML `DocType` string ("webm", "matroska", …) from the header element,
/// parsed instead of searched for in a fixed window.
fn ebml_doc_type(bytes: &[u8]) -> Option<&str> {
    // EBML header id 0x1A45DFA3, then its size.
    if !bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return None;
    }
    let (header_len, size_width) = read_ebml_vint(bytes, 4)?;
    let mut at = 4 + size_width;
    let end = at.checked_add(header_len as usize)?.min(bytes.len());
    let mut elements = 0usize;
    while at < end {
        elements += 1;
        // `file-type` bounds the walk; a DocType is always near the start.
        if elements > 256 {
            return None;
        }
        let (id, id_width) = read_ebml_id(bytes, at)?;
        at += id_width;
        let (len, len_width) = read_ebml_vint(bytes, at)?;
        at += len_width;
        if id == 0x4282 {
            // DocType is a short string; the payload may be shorter than the
            // declared length only if the file is truncated, which we refuse.
            if len > 64 || at + len as usize > bytes.len() {
                return None;
            }
            let raw = &bytes[at..at + len as usize];
            let text = raw.split(|byte| *byte == 0).next().unwrap_or(raw);
            return std::str::from_utf8(text).ok();
        }
        at = at.checked_add(len as usize)?;
    }
    None
}

/// Structural media detection: maps the bytes to one accepted media MIME.
pub fn detect_media_format(bytes: &[u8]) -> Option<AcceptedMediaFormat> {
    if bytes.len() < 4 {
        return None;
    }
    let mime: &'static str = if &bytes[0..3] == b"ID3" {
        "audio/mpeg"
    } else if bytes[0] == 0xFF && (bytes[1] & 0xF6) == 0xF0 {
        // ADTS AAC sync (0xFFF with layer bits 00).
        "audio/aac"
    } else if bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        "audio/mpeg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        "audio/wav"
    } else if bytes.starts_with(b"fLaC") {
        "audio/flac"
    } else if bytes.starts_with(b"OggS") {
        // Intentional improvement over `file-type`, which reports every Ogg
        // stream as audio/ogg: an Ogg carrying a Theora video stream is named
        // video/ogg. Both MIMEs are on the allowlist, so nothing is refused
        // that Bun would accept; the recorded type is just more accurate.
        let window = &bytes[..bytes.len().min(64 * 1024)];
        if window.windows(6).any(|w| w == b"theora") {
            "video/ogg"
        } else {
            "audio/ogg"
        }
    } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        // `file-type` names the EBML DocType: webm is accepted, matroska is
        // named video/matroska and refused by the allowlist lookup below.
        match ebml_doc_type(bytes) {
            Some("webm") => "video/webm",
            _ => return None,
        }
    } else if bytes.len() >= 8
        && matches!(&bytes[4..8], b"free" | b"mdat" | b"moov" | b"wide")
    {
        // `file-type`'s QuickTime variants that do not start with an ftyp box.
        "video/quicktime"
    } else if let Some(ftyp_mime) = iso_ftyp_mime(bytes) {
        ftyp_mime
    } else {
        return None;
    };
    accepted_media_format_for(mime)
}
