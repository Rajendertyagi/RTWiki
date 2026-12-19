use super::*;
use crate::core::config;
use crate::documents::trait_api::DocumentFormat;
use crate::features::import::models::DetectedUpload;
use crate::features::pages::models::PageType;

#[test]
fn sha256_matches_known_vectors() {
  fn hex(digest: [u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
  }
  // FIPS 180-4 / NIST CAVP vectors: empty and short inputs, the 56-byte
  // vector that needs a second padding block, and one million 'a'.
  assert_eq!(
    hex(sha256(b"")),
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  );
  assert_eq!(
    hex(sha256(b"abc")),
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  );
  assert_eq!(
    hex(sha256(
      b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
    )),
    "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
  );
  let long = vec![b'a'; 1_000_000];
  assert_eq!(
    hex(sha256(&long)),
    "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
  );
  // The truncated checksum is the first 32 hex characters of the digest.
  assert_eq!(checksum_of(b""), "e3b0c44298fc1c149afbf4c8996fb924");
  assert_eq!(checksum_of(b"abc"), "ba7816bf8f01cfea414140de5dae2223");
}

#[test]
fn content_serializers_emit_bun_key_order_and_escaping() {
  assert_eq!(
    content::serialize_markdown_content("line\nquote\""),
    r#"{"version":1,"markdown":"line\nquote\""}"#
  );
  assert_eq!(
    content::serialize_file_content("/api/attachments/x", "a.docx", "application/pdf"),
    r#"{"version":1,"attachmentUrl":"/api/attachments/x","displayName":"a.docx","detectedFormat":"application/pdf"}"#
  );
  assert_eq!(
    content::serialize_code_content("py", "print(1)"),
    r#"{"version":1,"language":"py","source":"print(1)"}"#
  );
  assert_eq!(
    content::serialize_html_content_import("<p>x</p>"),
    r#"{"version":3,"html":"<p>x</p>","jsEnabled":false}"#
  );
}

#[test]
fn csv_conversion_matches_bun_semantics() {
  let (markdown, warnings) = csv_to_markdown("a,b\n1,2\n");
  assert_eq!(markdown, "| a | b |\n| --- | --- |\n| 1 | 2 |");
  assert!(warnings.is_empty());

  let (markdown, warnings) = csv_to_markdown("a,b\n\"unterminated,row");
  assert_eq!(markdown, "a,b\n\"unterminated,row");
  assert_eq!(warnings[0].code, "csv/parse_fallback");

  let rows = (0..config::CSV_TABLE_MAX_ROWS + 5)
    .map(|i| format!("r{i},v{i}"))
    .collect::<Vec<_>>()
    .join("\n");
  let (_, warnings) = csv_to_markdown(&format!("name,value\n{rows}"));
  assert_eq!(warnings[0].code, "csv/truncated");
}

/// The import wrapper must map the shared converter's warnings one-to-one:
/// both the parse fallback and the row-cap truncation keep their code and
/// message, so the two callers of `documents::text_csv` stay identical.
#[test]
fn csv_wrapper_preserves_the_shared_warning_codes_and_messages() {
  let rows = (0..config::CSV_TABLE_MAX_ROWS + 5)
    .map(|i| format!("r{i},v{i}"))
    .collect::<Vec<_>>()
    .join("\n");
  let truncated = format!("name,value\n{rows}");
  for input in ["a,b\n\"unterminated,row", truncated.as_str()] {
    let (shared_markdown, shared_warnings) = crate::documents::text_csv::csv_to_markdown(input);
    let (markdown, warnings) = csv_to_markdown(input);
    assert_eq!(markdown, shared_markdown);
    let mapped: Vec<(&str, &str)> = warnings
      .iter()
      .map(|warning| (warning.code.as_str(), warning.message.as_str()))
      .collect();
    let expected: Vec<(&str, &str)> = shared_warnings
      .iter()
      .map(|warning| (warning.code.as_str(), warning.message.as_str()))
      .collect();
    assert!(
      !expected.is_empty(),
      "{input:?} must warn through both paths"
    );
    assert_eq!(mapped, expected, "{input:?}");
  }
}

/// JS `slice` counts UTF-16 units; truncation must drop a surrogate pair
/// whole rather than keep half of it (which `from_utf16_lossy` rendered as
/// U+FFFD). Both truncation sites are exercised at their exact boundary.
#[test]
fn utf16_truncation_never_splits_a_surrogate_pair() {
  // imported_note_title clamps at MAX_PAGE_TITLE_LENGTH (200 units).
  let split = format!("{}.md", "a".repeat(199) + "😀b");
  let clamped = imported_note_title(&split);
  assert_eq!(clamped, "a".repeat(199), "the two-unit emoji does not fit");
  assert_eq!(clamped.encode_utf16().count(), 199);
  assert!(!clamped.contains('\u{FFFD}'), "no half pair survives");
  // Exactly at the boundary the pair is kept.
  let exact = format!("{}.md", "a".repeat(198) + "😀");
  assert_eq!(imported_note_title(&exact), "a".repeat(198) + "😀");

  // normalise_original_name clamps at MAX_STORED_NAME_CHARS (120 units).
  let split = "a".repeat(119) + "😀b";
  let cleaned = normalise_original_name(&split).expect("name");
  assert_eq!(cleaned, "a".repeat(119));
  assert_eq!(cleaned.encode_utf16().count(), 119);
  assert!(!cleaned.contains('\u{FFFD}'), "no half pair survives");
  let exact = "a".repeat(118) + "😀";
  assert_eq!(
    normalise_original_name(&exact),
    Some("a".repeat(118) + "😀")
  );
}

#[test]
fn routing_defaults_follow_the_format_matrix() {
  let text = DetectedUpload::Text {
    format: DocumentFormat::Md,
    raw_text: "# x".to_string(),
    truncated: false,
  };
  let route = route_import(&text, "x.md", None, None);
  assert_eq!(route.intent, super::super::models::ImportIntent::Convert);
  assert_eq!(route.target_type, Some(PageType::Markdown));

  let html = DetectedUpload::Text {
    format: DocumentFormat::Html,
    raw_text: "<p>x</p>".to_string(),
    truncated: false,
  };
  let route = route_import(&html, "x.html", None, None);
  assert_eq!(route.target_type, Some(PageType::Html));
  assert!(route
    .warnings
    .iter()
    .any(|w| w.code == "html_scripts_disabled"));

  let mismatch = DetectedUpload::Text {
    format: DocumentFormat::Txt,
    raw_text: "x".to_string(),
    truncated: false,
  };
  let route = route_import(&mismatch, "x.pdf", None, None);
  assert!(route
    .warnings
    .iter()
    .any(|w| w.code == "extension_mismatch"));
}

#[test]
fn png_structure_requires_ihdr_and_iend() {
  let mut png = images::PNG_SIGNATURE.to_vec();
  // IHDR length 13, type, 13 data bytes, crc
  png.extend_from_slice(&13u32.to_be_bytes());
  png.extend_from_slice(b"IHDR");
  let mut ihdr = vec![0u8; 13];
  ihdr[0..4].copy_from_slice(&2u32.to_be_bytes());
  ihdr[4..8].copy_from_slice(&3u32.to_be_bytes());
  png.extend_from_slice(&ihdr);
  png.extend_from_slice(&[0, 0, 0, 0]);
  // IDAT
  png.extend_from_slice(&1u32.to_be_bytes());
  png.extend_from_slice(b"IDAT");
  png.push(0);
  png.extend_from_slice(&[0, 0, 0, 0]);
  // IEND
  png.extend_from_slice(&0u32.to_be_bytes());
  png.extend_from_slice(b"IEND");
  png.extend_from_slice(&[0, 0, 0, 0]);
  assert!(images::png_valid(&png));
  assert_eq!(images::png_dimensions(&png), (Some(2), Some(3)));

  // Bare signature + junk is refused.
  let mut junk = images::PNG_SIGNATURE.to_vec();
  junk.extend_from_slice(b"junkjunkjunkjunkjunkjunkjunkjunk");
  assert!(!images::png_valid(&junk));
}

/// A JPEG segment whose length field is smaller than the two bytes it spans
/// must stop the walk instead of stepping onto unrelated bytes and reading
/// fake SOF dimensions from them.
#[test]
fn jpeg_segments_shorter_than_two_bytes_are_rejected() {
  let jpeg = crate::features::import::models::accepted_image_format_for("image/jpeg")
    .expect("jpeg is accepted");
  for length in [0u16, 1u16] {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend_from_slice(&length.to_be_bytes());
    // A fake SOF immediately after: without the guard the cursor lands on it
    // and reports its bogus 3x2 dimensions.
    bytes.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x03]);
    assert_eq!(
      read_dimensions(&bytes, jpeg),
      (None, None),
      "length {length}"
    );
  }
  // A well-formed segment still walks to the real SOF.
  let mut valid = vec![
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0xFF, 0xC0, 0x00, 0x11, 0x08,
  ];
  valid.extend_from_slice(&[0x00, 0x02, 0x00, 0x03]);
  assert_eq!(read_dimensions(&valid, jpeg), (Some(3), Some(2)));
}

fn ftyp(brand: &[u8; 4]) -> Vec<u8> {
  let mut out = Vec::new();
  out.extend_from_slice(&16u32.to_be_bytes());
  out.extend_from_slice(b"ftyp");
  out.extend_from_slice(brand);
  out.extend_from_slice(&0u32.to_be_bytes());
  out.extend_from_slice(brand);
  out
}

#[test]
fn media_ftyp_brands_match_the_allowlist() {
  for brand in [
    b"mp42", b"isom", b"mp4 ", b"avc1", b"dash", b"m4v ", b"M4P ",
  ] {
    assert_eq!(
      images::detect_media_format(&ftyp(brand)).map(|format| format.mime),
      Some("video/mp4"),
      "{:?}",
      String::from_utf8_lossy(brand)
    );
  }
  // The M4A family is audio (the documented improvement: file-type says
  // audio/x-m4a, which the allowlist would refuse).
  for brand in [b"M4A ", b"M4B ", b"F4A "] {
    assert_eq!(
      images::detect_media_format(&ftyp(brand)).map(|format| format.mime),
      Some("audio/mp4"),
      "{:?}",
      String::from_utf8_lossy(brand)
    );
  }
  assert_eq!(
    images::detect_media_format(&ftyp(b"qt  ")).map(|format| format.mime),
    Some("video/quicktime")
  );
  // Brands file-type names as HEIC/HEIF, 3GP/3G2, JPEG-XL, AVIF or Canon CR3
  // are refused because acceptedMediaFormatFor refuses their MIME.
  for brand in [
    b"heic", b"heix", b"mif1", b"msf1", b"3gp4", b"3g2a", b"jxl ", b"avif", b"crx ",
  ] {
    assert_eq!(
      images::detect_media_format(&ftyp(brand)),
      None,
      "{:?} must be refused",
      String::from_utf8_lossy(brand)
    );
  }
  // The QuickTime variants that do not open with an ftyp box.
  let mut mov = vec![0u8, 0, 0, 8];
  mov.extend_from_slice(b"moov");
  assert_eq!(
    images::detect_media_format(&mov).map(|format| format.mime),
    Some("video/quicktime")
  );
}

fn ebml_header(doc_type: &[u8]) -> Vec<u8> {
  let mut children = Vec::new();
  // EBMLVersion: id 0x4286, size 1, value 1.
  children.extend_from_slice(&[0x42, 0x86, 0x81, 0x01]);
  // DocType: id 0x4282, one-byte size, payload.
  children.extend_from_slice(&[0x42, 0x82, 0x80 | doc_type.len() as u8]);
  children.extend_from_slice(doc_type);
  let mut out = vec![0x1A, 0x45, 0xDF, 0xA3];
  out.push(0x80 | children.len() as u8);
  out.extend_from_slice(&children);
  out
}

#[test]
fn ebml_doc_type_decides_webm_and_refuses_matroska() {
  assert_eq!(
    images::detect_media_format(&ebml_header(b"webm")).map(|format| format.mime),
    Some("video/webm")
  );
  // Matroska is a real type file-type names video/matroska; the allowlist
  // refuses it, and the DocType is parsed rather than searched for.
  assert_eq!(images::detect_media_format(&ebml_header(b"matroska")), None);
  assert_eq!(images::detect_media_format(&ebml_header(b"other")), None);
  // An EBML stream with no DocType is not guessed from a stray 'webm'.
  let no_type = vec![
    0x1A, 0x45, 0xDF, 0xA3, // EBML header
    0x84, // size 4
    0x42, 0x86, 0x81, 0x01, // EBMLVersion = 1
  ];
  assert_eq!(images::detect_media_format(&no_type), None);
}

#[test]
fn imported_titles_strip_extension_and_clamp() {
  assert_eq!(imported_note_title("note.md"), "note");
  assert_eq!(imported_note_title("  spaced.txt "), "spaced");
  assert_eq!(imported_note_title("no-extension"), "no-extension");
  assert_eq!(imported_note_title(".hidden"), ".hidden");
  assert_eq!(
    imported_note_title(&format!("{}.md", "a".repeat(300))).len(),
    200
  );
}

#[test]
fn original_names_are_cleaned_as_data() {
  assert_eq!(
    normalise_original_name("my\\shot .png"),
    Some("myshot .png".to_string())
  );
  assert_eq!(
    normalise_original_name("../../etc/passwd"),
    Some("....etcpasswd".to_string())
  );
  assert_eq!(normalise_original_name("   "), None);
  assert_eq!(
    normalise_original_name(&"x".repeat(200)).map(|n| n.len()),
    Some(120)
  );
}
