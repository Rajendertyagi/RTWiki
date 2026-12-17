use super::*;

#[test]
fn embedded_image_parity_matches_bun_counts_bytes_and_mimes() {
  let reference = reference();
  for name in ["sample.docx", "sample.pptx", "sample.pdf"] {
    let expected = reference.get(name).expect("reference row");
    let doc = parse(name).unwrap_or_else(|e| panic!("{name} should parse: {e:?}"));
    let expected_images = expected["images"].as_array().expect("Bun images");
    assert_eq!(
      doc.images.len(),
      expected_images.len(),
      "{name}: embedded image count must match Bun"
    );
    let expected_bytes: u64 = expected_images
      .iter()
      .map(|img| img["byteSize"].as_u64().unwrap_or(0))
      .sum();
    let actual_bytes: usize = doc.images.iter().map(|img| img.bytes.len()).sum();
    assert_eq!(
      actual_bytes as u64, expected_bytes,
      "{name}: total embedded image bytes must match Bun"
    );
    let mut expected_mimes: Vec<&str> = expected_images
      .iter()
      .map(|img| img["mimeType"].as_str().unwrap_or(""))
      .collect();
    let mut actual_mimes: Vec<&str> = doc
      .images
      .iter()
      .map(|img| img.mime_type.as_str())
      .collect();
    expected_mimes.sort();
    actual_mimes.sort();
    assert_eq!(actual_mimes, expected_mimes, "{name}: image MIME types");
    eprintln!(
      "{name}: {} image(s), {actual_bytes} bytes total (Bun {expected_bytes})",
      doc.images.len()
    );
  }
}

#[test]
fn hostile_links_and_empty_alt_text_match_bun() {
  let reference = reference();
  let expected = reference.get("sample.docx").expect("reference row");
  let doc = parse("sample.docx").expect("sample.docx parses");
  let markdown = doc.markdown.as_deref().expect("markdown present");

  // Bun emits `[hostile link]()` for the javascript: target (measured);
  // the safe link is byte-identical, and no javascript: survives.
  assert!(
    markdown.contains("[hostile link]()"),
    "hostile target neutralised like Bun: {markdown}"
  );
  assert!(
    !markdown.contains("javascript:"),
    "no javascript: target survives: {markdown}"
  );
  assert!(
    markdown.contains("[good link](https://example.com/spike)"),
    "safe link unchanged: {markdown}"
  );

  // Bun's image altText is null when the source has none; anydoc yields an
  // empty string, which must map to None rather than Some("").
  assert!(expected["images"][0]["altText"].is_null(), "Bun altText");
  assert_eq!(doc.images.len(), 1);
  assert_eq!(
    doc.images[0].alt_text, None,
    "empty anydoc alt maps to null, not an empty string"
  );
}
