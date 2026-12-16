//! anydoc adapter (Phase 6 Round A selection).
//!
//! Selected by the frozen-corpus evaluation (`spikes/parser-phase6/`):
//! anydoc 0.2.5 led Office/ODF/RTF/EPUB on token-Dice similarity to the Bun
//! `officeparser` reference (1.000 on docx/xlsx/odt/ods/odp/rtf) with
//! embedded-image counts matching Bun, and its 144-package licence closure
//! contains no MPL-2.0/GPL (see the Round A report). PDF is deliberately
//! excluded here: pdf_oxide led PDF evaluation and its adapter lands in
//! Round B. Legacy DOC/XLS/PPT are excluded because Bun stores them
//! view-only with no extraction (Track A2) — detection handles them.
//!
//! anydoc's public API offers Markdown rendering and the document model as
//! separate calls, so extraction parses twice (model for text/images,
//! renderer for Markdown). The worker-process deadline bounds the cost.
//! Recoverable skips inside anydoc are logged, not structured (Round B
//! investigation: `lib.rs` states skipped-content events go through the
//! `log` facade and "are not a stable API"; the document model carries no
//! warnings field), so Bun's `parts_not_read` warning has no signal to
//! map from on this path — recorded as a known difference in the Phase 6
//! results block. The pdf_oxide adapter does map its structured
//! diagnostics (see `pdf.rs`).

use crate::documents::trait_api::{
  flatten_search_text, DocumentFormat, DocumentMetadata, DocumentParseError, DocumentParser,
  ExtractedDocument, ExtractedImage, ExtractionWarning, ParseLimits, RefusalDetail,
};
use anydoc::model::{Block, CellSlot, ImageSource, Inline};
use std::collections::HashMap;

/// Image MIME types RTWiki stores (port of `ACCEPTED_IMAGE_FORMATS`,
/// `src/shared/attachments/image-formats.ts`). Embedded assets outside this
/// list are skipped and surfaced via `images_not_imported`, exactly as Bun's
/// `extractImages` does (`document-to-markdown.ts:110-115`).
const ACCEPTED_IMAGE_MIMES: &[&str] = &[
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/avif",
  "image/bmp",
];

pub struct AnydocParser;

fn anydoc_format(format: DocumentFormat) -> Option<anydoc::Format> {
  Some(match format {
    DocumentFormat::Docx
    | DocumentFormat::Docm
    | DocumentFormat::Dotx
    | DocumentFormat::Dotm => anydoc::Format::Docx,
    DocumentFormat::Xlsx
    | DocumentFormat::Xlsm
    | DocumentFormat::Xltx
    | DocumentFormat::Xltm => anydoc::Format::Excel,
    DocumentFormat::Pptx
    | DocumentFormat::Pptm
    | DocumentFormat::Potx
    | DocumentFormat::Potm
    | DocumentFormat::Ppsx
    | DocumentFormat::Ppsm => anydoc::Format::Pptx,
    DocumentFormat::Odt => anydoc::Format::Odt,
    DocumentFormat::Ods => anydoc::Format::Ods,
    DocumentFormat::Odp => anydoc::Format::Odp,
    DocumentFormat::Rtf => anydoc::Format::Rtf,
    DocumentFormat::Epub => anydoc::Format::Epub,
    _ => return None,
  })
}

fn map_error(err: anydoc::ConvertError) -> DocumentParseError {
  match err {
    anydoc::ConvertError::Encrypted => DocumentParseError::PasswordProtected,
    anydoc::ConvertError::ResourceLimit { .. } => DocumentParseError::ExtractFailed {
      detail: RefusalDetail::LimitExceeded,
    },
    anydoc::ConvertError::Unsupported(_) => DocumentParseError::UnsupportedType,
    // NeedsOcr is PDF-only in anydoc and PDF is not supported here; any
    // other variant (Malformed/MissingPart/Io/future) is a malformed refusal.
    _ => DocumentParseError::malformed(),
  }
}

/// Collect plain text and image alt/unavailable facts from inline runs.
struct WalkFacts {
  alt_by_asset: HashMap<usize, String>,
  unavailable_images: usize,
}

fn collect_inline_facts(inlines: &[Inline], facts: &mut WalkFacts) {
  for inline in inlines {
    match inline {
      Inline::Link { content, .. } => collect_inline_facts(content, facts),
      Inline::Image { alt, source } => match source {
        ImageSource::Asset(id) => {
          facts.alt_by_asset.entry(id.0).or_insert_with(|| alt.clone());
        }
        ImageSource::Unavailable => facts.unavailable_images += 1,
        ImageSource::External(_) => {}
      },
      _ => {}
    }
  }
}

/// Alt text for an extracted image, in Bun's shape: the first occurrence
/// for an asset wins, and an empty string is reported as `None` (Bun's
/// `altText ?? null`) rather than `Some("")`.
fn alt_text_for(facts: &WalkFacts, asset_id: usize) -> Option<String> {
  facts
    .alt_by_asset
    .get(&asset_id)
    .cloned()
    .filter(|alt| !alt.is_empty())
}

fn collect_block_facts(blocks: &[Block], facts: &mut WalkFacts) {
  for block in blocks {
    match block {
      Block::Heading { content, .. } | Block::Paragraph(content) => {
        collect_inline_facts(content, facts)
      }
      Block::List(list) => {
        for item in &list.items {
          collect_block_facts(&item.blocks, facts);
        }
      }
      Block::Table(table) => {
        for row in &table.grid {
          for slot in row {
            if let CellSlot::Origin(cell) = slot {
              collect_block_facts(&cell.blocks, facts);
            }
          }
        }
      }
      Block::BlockQuote(blocks) => collect_block_facts(blocks, facts),
      _ => {}
    }
  }
}

/// Whether `scheme` has the shape of a URI scheme (`[a-z][a-z0-9+.-]*`).
fn is_uri_scheme(scheme: &str) -> bool {
  let mut chars = scheme.chars();
  match chars.next() {
    Some(first) if first.is_ascii_alphabetic() => {}
    _ => return false,
  }
  chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Sanitize one Markdown link/image destination exactly as Bun's Markdown
/// generator does (`officeparser` `sanitizeMarkdownUrl`): control
/// characters are stripped before the scheme check, `//host` is read as
/// `https://host`, only http/https/mailto/tel survive (plus `data:image/*`
/// for images), and a surviving target is percent-encoded for the
/// characters that could break out of `](...)`.
fn sanitize_markdown_target(target: &str, allow_data_image: bool) -> String {
  let trimmed = target.trim();
  let stripped: String = trimmed
    .chars()
    .filter(|c| !c.is_ascii_control())
    .collect();
  let normalized = if let Some(rest) = stripped.strip_prefix("//") {
    if rest.starts_with('/') {
      return String::new();
    }
    format!("https:{stripped}")
  } else {
    stripped
  };
  if let Some(colon) = normalized.find(':') {
    let scheme = &normalized[..colon];
    if is_uri_scheme(scheme) {
      let lower = scheme.to_ascii_lowercase();
      let allowed = matches!(lower.as_str(), "http" | "https" | "mailto" | "tel")
        || (allow_data_image
          && lower == "data"
          && normalized[colon + 1..]
            .to_ascii_lowercase()
            .starts_with("image/"));
      if !allowed {
        return String::new();
      }
    }
  }
  let mut encoded = String::with_capacity(normalized.len());
  for c in normalized.chars() {
    if c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '"' | '`' | '\\') {
      encoded.push_str(&format!("%{:02X}", c as u32));
    } else {
      encoded.push(c);
    }
  }
  // `&` before an entity-looking sequence becomes `&amp;` (the JS
  // lookahead `&(?=#\d+;|#[xX][0-9a-fA-F]+;|[A-Za-z][A-Za-z0-9]*;)`).
  let chars: Vec<char> = encoded.chars().collect();
  let mut out = String::with_capacity(encoded.len());
  for (index, c) in chars.iter().enumerate() {
    if *c != '&' {
      out.push(*c);
      continue;
    }
    let rest: String = chars[index + 1..]
      .iter()
      .take_while(|c| c.is_ascii_alphanumeric() || **c == '#' || **c == ';')
      .collect();
    let looks_like_entity = if let Some(body) = rest.strip_prefix('#') {
      let digits = body.trim_end_matches(';');
      !digits.is_empty()
        && rest.ends_with(';')
        && (digits.chars().all(|d| d.is_ascii_digit())
          || ((digits.starts_with('x') || digits.starts_with('X'))
            && digits[1..].chars().all(|d| d.is_ascii_hexdigit())))
    } else {
      let name = rest.trim_end_matches(';');
      rest.ends_with(';')
        && name.starts_with(|n: char| n.is_ascii_alphabetic())
        && name.chars().all(|n| n.is_ascii_alphanumeric())
    };
    if looks_like_entity {
      out.push_str("&amp;");
    } else {
      out.push('&');
    }
  }
  out
}

/// Rewrite every inline Markdown link/image destination through
/// [`sanitize_markdown_target`]. anydoc's renderer writes document-supplied
/// URLs verbatim; Bun's Markdown generator neutralizes hostile schemes.
fn sanitize_markdown_links(markdown: &str) -> String {
  let bytes = markdown.as_bytes();
  let mut out = String::with_capacity(markdown.len());
  // Destination spans already written into `out`, so the backwards label scan
  // never mistakes a bracket inside an earlier URL for a label opener.
  let mut destinations: Vec<(usize, usize)> = Vec::new();
  let mut i = 0usize;
  while i < bytes.len() {
    if bytes[i] == b']' && bytes.get(i + 1) == Some(&b'(') {
      let is_image = closes_image_label(&out, &destinations);
      out.push_str("](");
      let mut j = i + 2;
      while matches!(bytes.get(j), Some(b' ' | b'\t')) {
        j += 1;
      }
      if bytes.get(j) == Some(&b'<') {
        let start = j + 1;
        match bytes[start..].iter().position(|b| *b == b'>') {
          Some(offset) => {
            let end = start + offset;
            let span_start = out.len();
            out.push_str(&sanitize_markdown_target(
              &markdown[start..end],
              is_image,
            ));
            destinations.push((span_start, out.len()));
            i = end + 1;
            continue;
          }
          None => {
            // Unterminated angle destination: fall through treating the
            // rest of the line as an ordinary destination.
          }
        }
      }
      let start = j;
      let mut depth = 0usize;
      while j < bytes.len() {
        match bytes[j] {
          b'\\' => {
            j += 2;
            continue;
          }
          b'(' => depth += 1,
          b')' if depth == 0 => break,
          b')' => depth -= 1,
          _ => {}
        }
        j += 1;
      }
      let end = j.min(bytes.len());
      let span_start = out.len();
      out.push_str(&sanitize_markdown_target(&markdown[start..end], is_image));
      destinations.push((span_start, out.len()));
      i = end;
      continue;
    }
    let ch = markdown[i..].chars().next().expect("in bounds");
    out.push(ch);
    i += ch.len_utf8();
  }
  out
}

/// Whether the `]` just seen closes an image label `![...]` rather than a
/// plain link label `[...]`. Brackets inside earlier link destinations are
/// skipped: they are URL bytes, not label structure.
fn closes_image_label(out: &str, destinations: &[(usize, usize)]) -> bool {
  let bytes = out.as_bytes();
  let mut depth = 0usize;
  let mut index = bytes.len();
  while index > 0 {
    if let Some((start, _)) = destinations
      .iter()
      .rev()
      .find(|(start, end)| *start < index && index <= *end)
    {
      index = *start;
      continue;
    }
    index -= 1;
    match bytes[index] {
      b']' => depth += 1,
      b'[' => {
        if depth == 0 {
          return index > 0 && bytes[index - 1] == b'!';
        }
        depth -= 1;
      }
      _ => {}
    }
  }
  false
}

fn plain_text_blocks(blocks: &[Block], out: &mut String) {
  for block in blocks {
    match block {
      Block::Heading { content, .. } | Block::Paragraph(content) => {
        out.push_str(&anydoc::model::inlines_to_plain_text(content));
        out.push('\n');
      }
      Block::List(list) => {
        for item in &list.items {
          plain_text_blocks(&item.blocks, out);
        }
      }
      Block::Table(table) => {
        for row in &table.grid {
          for slot in row {
            if let CellSlot::Origin(cell) = slot {
              plain_text_blocks(&cell.blocks, out);
            }
          }
          out.push('\n');
        }
      }
      Block::BlockQuote(blocks) => plain_text_blocks(blocks, out),
      Block::CodeBlock { text, .. } => {
        out.push_str(text);
        out.push('\n');
      }
      Block::Math(source) => {
        out.push_str(source);
        out.push('\n');
      }
      Block::Rule => out.push('\n'),
    }
  }
}

impl DocumentParser for AnydocParser {
  fn parser_id(&self) -> &'static str {
    "anydoc"
  }

  fn supports(&self, format: DocumentFormat) -> bool {
    anydoc_format(format).is_some()
  }

  fn extract(
    &self,
    bytes: &[u8],
    format: DocumentFormat,
    limits: &ParseLimits,
  ) -> Result<ExtractedDocument, DocumentParseError> {
    let fmt = anydoc_format(format).ok_or(DocumentParseError::UnsupportedType)?;

    let document = anydoc::to_document(bytes, fmt).map_err(map_error)?;
    let markdown = sanitize_markdown_links(&anydoc::to_markdown_bytes(bytes, fmt).map_err(map_error)?);
    // Bun's detector succeeds on a container even when no text can be read;
    // its *converter* is what refuses empty Markdown
    // (document-to-markdown.ts:254). Keep the stages separate: an empty
    // extraction is a valid detection result (`markdown: None`) so an
    // attachment-only upload stores it, while every page/conversion consumer
    // refuses it with Bun's conversion message.
    let markdown = if markdown.trim().is_empty() {
      None
    } else {
      Some(markdown)
    };

    let mut facts = WalkFacts {
      alt_by_asset: HashMap::new(),
      unavailable_images: 0,
    };
    collect_block_facts(&document.blocks, &mut facts);
    for note in &document.notes {
      collect_block_facts(&note.blocks, &mut facts);
    }

    let mut raw_text = String::new();
    plain_text_blocks(&document.blocks, &mut raw_text);
    for note in &document.notes {
      plain_text_blocks(&note.blocks, &mut raw_text);
    }
    let (text, truncated) = flatten_search_text(&raw_text, limits.max_text_source_chars);

    let mut images: Vec<ExtractedImage> = Vec::new();
    let mut skipped = 0usize;
    for asset in &document.assets {
      if !ACCEPTED_IMAGE_MIMES.contains(&asset.media_type.as_str()) {
        // Non-image assets (embedded objects) are not pictures to store;
        // Bun likewise only returns image attachments. Counted as skipped
        // only when the document actually referenced images we could not
        // bring across — handled below via unavailable facts.
        continue;
      }
      if asset.bytes.is_empty() {
        skipped += 1;
        continue;
      }
      let name = asset
        .origin_part
        .rsplit('/')
        .next()
        .unwrap_or("image")
        .to_string();
      let alt_text = alt_text_for(&facts, asset.id.0);
      images.push(ExtractedImage {
        name,
        mime_type: asset.media_type.clone(),
        bytes: asset.bytes.clone(),
        alt_text,
      });
    }

    let mut warnings = Vec::new();
    if skipped > 0 || facts.unavailable_images > 0 {
      warnings.push(ExtractionWarning::images_not_imported());
    }

    Ok(ExtractedDocument {
      format,
      text,
      markdown,
      metadata: DocumentMetadata::default(),
      images,
      warnings,
      truncated,
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn supports_office_odf_rtf_epub_but_not_pdf_or_legacy() {
    for format in [
      DocumentFormat::Docx,
      DocumentFormat::Docm,
      DocumentFormat::Dotx,
      DocumentFormat::Dotm,
      DocumentFormat::Xlsx,
      DocumentFormat::Xlsm,
      DocumentFormat::Xltx,
      DocumentFormat::Xltm,
      DocumentFormat::Pptx,
      DocumentFormat::Pptm,
      DocumentFormat::Potx,
      DocumentFormat::Potm,
      DocumentFormat::Ppsx,
      DocumentFormat::Ppsm,
      DocumentFormat::Odt,
      DocumentFormat::Ods,
      DocumentFormat::Odp,
      DocumentFormat::Rtf,
      DocumentFormat::Epub,
    ] {
      assert!(AnydocParser.supports(format), "{format:?}");
    }
    for format in [
      DocumentFormat::Pdf,
      DocumentFormat::Doc,
      DocumentFormat::Xls,
      DocumentFormat::Ppt,
      DocumentFormat::Odg,
      DocumentFormat::Tex,
      DocumentFormat::Txt,
      DocumentFormat::Csv,
    ] {
      assert!(!AnydocParser.supports(format), "{format:?}");
    }
  }

  #[test]
  fn hostile_markdown_targets_are_neutralised_like_bun() {
    // Bun's measured output for sample.docx is `[hostile link]()`.
    assert_eq!(
      sanitize_markdown_links("[hostile link](javascript:alert(1))"),
      "[hostile link]()"
    );
    // Measured through the production Bun path on a temp docx:
    // `[js link]()`, `[data link]()`, and the safe URL unchanged.
    assert_eq!(
      sanitize_markdown_links("[js link](javascript:alert(1))"),
      "[js link]()"
    );
    assert_eq!(
      sanitize_markdown_links("[data link](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)"),
      "[data link]()"
    );
    assert_eq!(
      sanitize_markdown_links("[safe link](https://example.com/ok?x=1&y=2)"),
      "[safe link](https://example.com/ok?x=1&y=2)"
    );
    // Control characters are stripped before the scheme check.
    assert_eq!(
      sanitize_markdown_links("[x](java\tscript:alert(1))"),
      "[x]()"
    );
    assert_eq!(sanitize_markdown_links("[x](vbscript:msgbox)"), "[x]()");
    // Allowed schemes and relative/fragment targets are unchanged.
    for safe in [
      "[x](https://example.com/a)",
      "[x](http://example.com)",
      "[x](mailto:a@b.c)",
      "[x](tel:+123)",
      "[x](#anchor)",
      "[x](relative/path)",
    ] {
      assert_eq!(sanitize_markdown_links(safe), safe, "{safe}");
    }
    // data:image is allowed for images only (officeparser allowDataImage).
    assert_eq!(
      sanitize_markdown_links("![a](data:image/png;base64,QQ==)"),
      "![a](data:image/png;base64,QQ==)"
    );
    // Characters that could break out of the destination are encoded.
    assert_eq!(
      sanitize_markdown_links("[x](https://e.com/a b)"),
      "[x](https://e.com/a%20b)"
    );
    assert_eq!(
      sanitize_markdown_links("[x](<https://e.com/a b>)"),
      "[x](https://e.com/a%20b)"
    );
  }

  #[test]
  fn empty_alt_text_is_dropped_and_real_alt_kept() {
    let mut facts = WalkFacts {
      alt_by_asset: HashMap::new(),
      unavailable_images: 0,
    };
    collect_inline_facts(
      &[Inline::Image {
        alt: String::new(),
        source: ImageSource::Asset(anydoc::model::AssetId(3)),
      }],
      &mut facts,
    );
    assert_eq!(alt_text_for(&facts, 3), None, "empty alt maps to null");

    collect_inline_facts(
      &[Inline::Image {
        alt: "real alt".to_string(),
        source: ImageSource::Asset(anydoc::model::AssetId(4)),
      }],
      &mut facts,
    );
    assert_eq!(alt_text_for(&facts, 4).as_deref(), Some("real alt"));

    // Bun dedupes an attachment and keeps the first alt (null here), even
    // when a later reference to the same asset carries text.
    collect_inline_facts(
      &[Inline::Image {
        alt: "later alt".to_string(),
        source: ImageSource::Asset(anydoc::model::AssetId(3)),
      }],
      &mut facts,
    );
    assert_eq!(alt_text_for(&facts, 3), None, "first occurrence wins");
  }

  #[test]
  fn error_mapping_uses_bun_codes() {
    assert_eq!(
      map_error(anydoc::ConvertError::Encrypted),
      DocumentParseError::PasswordProtected
    );
    assert_eq!(
      map_error(anydoc::ConvertError::ResourceLimit {
        limit: "test",
        detail: "test".to_string()
      })
      .refusal_detail(),
      Some(RefusalDetail::LimitExceeded)
    );
    assert_eq!(
      map_error(anydoc::ConvertError::Unsupported("x".to_string())),
      DocumentParseError::UnsupportedType
    );
  }
}
