use super::facts::{alt_text_for, collect_inline_facts, WalkFacts};
use super::markdown::{plain_text_blocks, sanitize_markdown_links};
use super::parser::{map_error, AnydocParser};
use crate::documents::trait_api::{
  DocumentFormat, DocumentParseError, DocumentParser, RefusalDetail, SearchTextFlattener,
};
use anydoc::model::{Block, ImageSource, Inline, Style};
use std::collections::HashMap;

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
    sanitize_markdown_links(
      "[data link](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==)"
    ),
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
fn multi_block_search_text_is_incremental_and_stops_at_the_cap() {
  let paragraph = |text: &str| {
    Block::Paragraph(vec![Inline::Text {
      text: text.to_string(),
      style: Style::default(),
    }])
  };
  let blocks = vec![paragraph("first block"), paragraph("second block")];

  // Blocks are joined by the flattener's own newline, which collapses to
  // one space exactly as the one-shot flattening does.
  let mut flat = SearchTextFlattener::new(1000);
  assert!(plain_text_blocks(&blocks, &mut flat));
  assert_eq!(
    flat.finish(),
    ("first block second block".to_string(), false)
  );

  // Once the cap is reached the walk stops instead of building more text.
  let mut flat = SearchTextFlattener::new(5);
  assert!(!plain_text_blocks(&blocks, &mut flat));
  assert_eq!(flat.finish(), ("first".to_string(), true));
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
