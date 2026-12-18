//! Searchable-text extraction (Phase 3 task 6).
//!
//! Faithful port of `src/server/services/search-extraction.ts` plus the
//! shared Markdown comment scanner it delegates to
//! (`src/shared/markdown/inline-comments.ts`, with
//! `honorEscapes: true, blockComments: true` — the exact options the
//! server extractor passes). The output is the text stored in
//! `search_index.content` and matched by the repository's `LIKE` query;
//! the FTS5 table is never queried (preserved from Bun).
//!
//! Rules preserved exactly (see the Bun source for the rationale of
//! each): HTML pages index body text only, excluding `script`/`style`/
//! `template` subtrees, comments and head metadata, with entities
//! decoded by the parser; rich pages index prose/code/captions/tables
//! at every nesting level but never formula/diagram/mind-map source,
//! unknown block types, or the unsupported-block preservation payload;
//! Markdown pages index the source with `%%…%%` comments stripped
//! *before* the cap; diagram pages index nothing; code/render pages
//! index their `source`; file pages index display name + detected
//! format only. Caps count UTF-16 code units like JavaScript `.length`
//! and `.slice`: 100,000 per source, 200,000 for the composed row with
//! the page's own text first.

use super::models::{
  first_utf16_units, parse_stored_json, release_stored_json, utf16_len, PageType,
  MAX_TEXT_SOURCE_CHARS, UNSUPPORTED_BLOCK_MARKER,
};
use crate::http::query::is_js_whitespace;
use serde_json::Value;

mod compose;
mod html;
mod rich;

use html::{
  collapse_js_whitespace, read_string_field, strip_markdown_inline_comments, SOURCE_SEPARATOR,
};

pub use compose::compose_searchable_content;
pub use html::{
  extract_searchable_html, SEARCH_EXTRACTION_MAX_CHARS, SEARCH_INDEX_MAX_CHARS,
  SEARCH_MAX_BLOCK_DEPTH,
};
pub use rich::{extract_searchable_content, extract_searchable_rich};

#[cfg(test)]
mod tests;
