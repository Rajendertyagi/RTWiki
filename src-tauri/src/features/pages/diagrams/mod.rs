//! Diagram source extraction and targeted edit (Phase 3 task 10).
//!
//! Faithful port of `src/server/diagrams/diagram-extraction.ts` plus the
//! visual-page schema it reads through
//! (`src/shared/schemas/visual-page-content.ts`) and the rich-document
//! structural validator the update path runs first
//! (`src/shared/schemas/rich-content.ts`). The page service
//! (`service.rs`) reuses the visual/rich validators for its own
//! create/update content checks, so each rule lives in exactly one place.
//!
//! Entries are addressed by traversal `index` — stored block ids are
//! optional and may repeat, so they are informational only (Bun
//! `diagram-extraction.ts:18-19`). Table cells are NOT walked: they hold
//! inline content, not blocks, and Bun's shared walker follows only
//! `children` arrays. Preserved, not "fixed".
//!
//! Errors are the service-layer [`PageError`] variants: malformed stored
//! content is [`PageError::DiagramMalformed`] (Bun reason `malformed`,
//! 422 at the route) and an out-of-range index is
//! [`PageError::DiagramNotFound`] (reason `not_found`, 404). Phase 4 maps
//! them to HTTP; no HTTP types appear here.

use super::models::{
  first_utf16_units, js_trim, parse_stored_json, release_stored_json, utf16_len, PageError,
  PageResult, PageType, MAX_TEXT_SOURCE_CHARS,
};
use serde_json::{Map, Value};

mod edit;
mod extraction;
mod validation;
mod visual_page;

pub use edit::{parse_diagram_index, update_diagram_source};
pub use extraction::{extract_diagrams, DiagramEntry};
pub use validation::{parse_rich_content, validate_rich_document, MAX_RICH_BLOCK_DEPTH};
pub(crate) use visual_page::json_number_eq;
pub use visual_page::{
  create_starter_visual_content, parse_visual_page_content, serialize_visual_page_blocks,
  NormalisedVisualPage, VisualPageBlock, VisualPageDiagramLanguage, DIAGRAM_STARTER_SOURCE,
  MAX_SAFE_INTEGER, MAX_VISUAL_PAGE_BLOCKS,
};

use extraction::{plain_content_to_string, walk_diagram_blocks};
use visual_page::normalize_language;
