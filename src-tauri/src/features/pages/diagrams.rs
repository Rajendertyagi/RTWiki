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
  js_trim, parse_stored_json, release_stored_json, utf16_len, PageError, PageResult, PageType,
  MAX_TEXT_SOURCE_CHARS,
};
use serde_json::{Map, Value};

/// Upper bound on diagram blocks per page (`MAX_VISUAL_PAGE_BLOCKS`).
pub const MAX_VISUAL_PAGE_BLOCKS: usize = 50;

/// Bound on rich block nesting (`MAX_RICH_BLOCK_DEPTH`): a top-level
/// block is depth 1; nothing deeper is visited or accepted.
pub const MAX_RICH_BLOCK_DEPTH: usize = 64;

/// Starter Mermaid source for a new Diagram page
/// (`DIAGRAM_STARTER_SOURCE`, defined once in shared constants).
pub const DIAGRAM_STARTER_SOURCE: &str = "graph TD\n    A[Start] --> B[End]";

/// The id a v1 page's single synthetic block reads as
/// (`LEGACY_SINGLE_BLOCK_ID`). Never persisted by a v1 read; a v1 page
/// rewritten by a targeted edit serializes back with this id (Bun
/// behaviour, asserted by its route tests).
const LEGACY_SINGLE_BLOCK_ID: &str = "main";

/// `Number.MAX_SAFE_INTEGER`: an over-range digit-string index is still a
/// valid integer format and is addressed as out of range with this value
/// (the list is capped at 50), never as malformed.
pub const MAX_SAFE_INTEGER: usize = 9_007_199_254_740_991;

// ---------------------------------------------------------------------------
// Diagram languages (`VISUAL_PAGE_DIAGRAM_LANGUAGES`)
// ---------------------------------------------------------------------------

/// Diagram languages a visual-page block may be written in. Mermaid is
/// the default every existing page already uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VisualPageDiagramLanguage {
  Mermaid,
  Plantuml,
  Graphviz,
}

impl VisualPageDiagramLanguage {
  /// Every language, in `VISUAL_PAGE_DIAGRAM_LANGUAGES` order.
  pub const ALL: [VisualPageDiagramLanguage; 3] = [
    VisualPageDiagramLanguage::Mermaid,
    VisualPageDiagramLanguage::Plantuml,
    VisualPageDiagramLanguage::Graphviz,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      VisualPageDiagramLanguage::Mermaid => "mermaid",
      VisualPageDiagramLanguage::Plantuml => "plantuml",
      VisualPageDiagramLanguage::Graphviz => "graphviz",
    }
  }

  /// Exact-match parse; `None` outside the union.
  pub fn from_str_exact(value: &str) -> Option<VisualPageDiagramLanguage> {
    VisualPageDiagramLanguage::ALL
      .iter()
      .copied()
      .find(|l| l.as_str() == value)
  }
}

/// Normalises a stored language value against the shared union,
/// defaulting to Mermaid (`normalizeLanguage`).
fn normalize_language(value: Option<&Value>) -> VisualPageDiagramLanguage {
  value
    .and_then(Value::as_str)
    .and_then(VisualPageDiagramLanguage::from_str_exact)
    .unwrap_or(VisualPageDiagramLanguage::Mermaid)
}

// ---------------------------------------------------------------------------
// Visual-page content (v1/v2 schema, `visual-page-content.ts`)
// ---------------------------------------------------------------------------

/// One diagram block on a dedicated Diagram page, normalised on read:
/// `language` is always present (Mermaid when the stored block omitted
/// it). `width`/`height` are the block's own box as pixel strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualPageBlock {
  pub id: String,
  pub source: String,
  pub language: VisualPageDiagramLanguage,
  pub width: Option<String>,
  pub height: Option<String>,
}

/// The normalised shape every caller works with, whichever version was
/// stored. The stored `type` marker (including retired `mindmap`) always
/// normalises to the canonical Diagram page type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalisedVisualPage {
  pub blocks: Vec<VisualPageBlock>,
}

/// True when `value` is the JSON number `n` (JS `z.literal(n)` accepts
/// `2` and `2.0` alike; both parse to the same JS number).
pub(crate) fn json_number_eq(value: &Value, n: i64) -> bool {
  value.as_i64() == Some(n) || value.as_f64() == Some(n as f64)
}

/// Zod string-length rule: `.min/.max` count UTF-16 code units.
fn visual_string_len_ok(value: &str, min: usize, max: usize) -> bool {
  let len = utf16_len(value);
  len >= min && len <= max
}

/// Validates one stored v2 block object (`VisualPageBlockSchema`, a
/// non-strict `z.object`: unknown keys are ignored on read, exactly as
/// Zod strips them). Returns the normalised block.
fn parse_visual_block(value: &Value) -> Option<VisualPageBlock> {
  let obj = value.as_object()?;
  let id = obj.get("id")?.as_str()?;
  if !visual_string_len_ok(id, 1, 64) {
    return None;
  }
  let source = obj.get("source")?.as_str()?;
  if !visual_string_len_ok(source, 0, MAX_TEXT_SOURCE_CHARS) {
    return None;
  }
  let language = match obj.get("language") {
    None => VisualPageDiagramLanguage::Mermaid,
    Some(v) => VisualPageDiagramLanguage::from_str_exact(v.as_str()?)?,
  };
  let width = match obj.get("width") {
    None => None,
    Some(v) => {
      let s = v.as_str()?;
      if !visual_string_len_ok(s, 0, 16) {
        return None;
      }
      Some(s.to_string())
    }
  };
  let height = match obj.get("height") {
    None => None,
    Some(v) => {
      let s = v.as_str()?;
      if !visual_string_len_ok(s, 0, 16) {
        return None;
      }
      Some(s.to_string())
    }
  };
  Some(VisualPageBlock {
    id: id.to_string(),
    source: source.to_string(),
    language,
    width,
    height,
  })
}

/// Stored type markers accepted on read, including the retired
/// `mindmap` (normalised away to Diagram).
fn is_stored_visual_type(value: Option<&Value>) -> bool {
  matches!(value.and_then(Value::as_str), Some("diagram") | Some("mindmap"))
}

/// Parses stored visual-page content into blocks, accepting both
/// versions. Total: malformed or foreign content yields the contained
/// error string rather than a throw, so a corrupt page shows a message
/// instead of taking the workspace down. Port of
/// `parseVisualPageContent`; the error strings are Bun's verbatim.
pub fn parse_visual_page_content(stored: &str) -> Result<NormalisedVisualPage, String> {
  if js_trim(stored).is_empty() {
    return Err("Stored content is empty.".to_string());
  }
  let Some(raw) = parse_stored_json(js_trim(stored)) else {
    return Err("Stored content is not a valid visual page document.".to_string());
  };
  let result = parse_visual_page_value(&raw);
  release_stored_json(raw);
  result
}

fn parse_visual_page_value(raw: &Value) -> Result<NormalisedVisualPage, String> {
  let invalid = || "Stored content is not a valid visual page document.".to_string();
  let Some(obj) = raw.as_object() else {
    return Err(invalid());
  };
  // v2 first, exactly as Bun tries the schemas.
  if json_number_eq(obj.get("version").unwrap_or(&Value::Null), 2)
    && is_stored_visual_type(obj.get("type"))
  {
    if let Some(blocks_value) = obj.get("blocks").and_then(Value::as_array) {
      if (1..=MAX_VISUAL_PAGE_BLOCKS).contains(&blocks_value.len()) {
        let mut blocks = Vec::with_capacity(blocks_value.len());
        let mut ok = true;
        for block in blocks_value {
          match parse_visual_block(block) {
            Some(parsed) => blocks.push(parsed),
            None => {
              ok = false;
              break;
            }
          }
        }
        if ok {
          return Ok(NormalisedVisualPage { blocks });
        }
      }
    }
  }
  // v1: a single source string, read as one synthetic `main` block.
  if json_number_eq(obj.get("version").unwrap_or(&Value::Null), 1)
    && is_stored_visual_type(obj.get("type"))
  {
    if let Some(source) = obj.get("source").and_then(Value::as_str) {
      if visual_string_len_ok(source, 0, MAX_TEXT_SOURCE_CHARS) {
        return Ok(NormalisedVisualPage {
          blocks: vec![VisualPageBlock {
            id: LEGACY_SINGLE_BLOCK_ID.to_string(),
            source: source.to_string(),
            language: VisualPageDiagramLanguage::Mermaid,
            width: None,
            height: None,
          }],
        });
      }
    }
  }
  Err(invalid())
}

/// Serialises a block list as v2 — the only version written.
/// `language` is omitted when Mermaid (the default), so existing
/// Mermaid pages serialise byte-identically; PlantUML/Graphviz are
/// written explicitly. At most [`MAX_VISUAL_PAGE_BLOCKS`] blocks are
/// written. Key order matches Bun's object construction (rest fields in
/// stored order, `language` appended last when present).
pub fn serialize_visual_page_blocks(blocks: &[VisualPageBlock]) -> String {
  let mut out_blocks: Vec<Value> = Vec::new();
  for block in blocks.iter().take(MAX_VISUAL_PAGE_BLOCKS) {
    let mut map = Map::new();
    map.insert("id".to_string(), Value::String(block.id.clone()));
    map.insert("source".to_string(), Value::String(block.source.clone()));
    if let Some(width) = &block.width {
      map.insert("width".to_string(), Value::String(width.clone()));
    }
    if let Some(height) = &block.height {
      map.insert("height".to_string(), Value::String(height.clone()));
    }
    if block.language != VisualPageDiagramLanguage::Mermaid {
      map.insert(
        "language".to_string(),
        Value::String(block.language.as_str().to_string()),
      );
    }
    out_blocks.push(Value::Object(map));
  }
  let mut top = Map::new();
  top.insert("version".to_string(), Value::Number(2.into()));
  top.insert(
    "type".to_string(),
    Value::String(PageType::Diagram.as_str().to_string()),
  );
  top.insert("blocks".to_string(), Value::Array(out_blocks));
  serde_json::to_string(&Value::Object(top)).unwrap_or_default()
}

/// Starter content used when a dedicated Diagram page is created.
pub fn create_starter_visual_content() -> String {
  serialize_visual_page_blocks(&[VisualPageBlock {
    id: LEGACY_SINGLE_BLOCK_ID.to_string(),
    source: DIAGRAM_STARTER_SOURCE.to_string(),
    language: VisualPageDiagramLanguage::Mermaid,
    width: None,
    height: None,
  }])
}

// ---------------------------------------------------------------------------
// Rich-document structural validation (`rich-content.ts`)
// ---------------------------------------------------------------------------

/// First `max_units` UTF-16 code units of `s` (JS `.slice(0, n)`). A
/// split surrogate pair decodes lossily to U+FFFD; JS would keep a lone
/// surrogate, which a Rust `String` cannot represent. Only reachable
/// when a cap boundary falls inside an astral character.
fn first_utf16_units(s: &str, max_units: usize) -> String {
  if utf16_len(s) <= max_units {
    return s.to_string();
  }
  let units: Vec<u16> = s.encode_utf16().take(max_units).collect();
  String::from_utf16_lossy(&units)
}

fn depth_fail() -> String {
  format!("Rich Note content is nested too deeply (maximum {MAX_RICH_BLOCK_DEPTH} levels).")
}

fn validate_inline_content(
  value: &Value,
  depth: usize,
  path: &str,
) -> Result<(), String> {
  if depth > MAX_RICH_BLOCK_DEPTH {
    return Err(depth_fail());
  }
  let Some(obj) = value.as_object() else {
    return Err(format!("{path} must be an inline content object."));
  };
  match obj.get("type").and_then(Value::as_str) {
    Some(t) if !t.is_empty() => {}
    _ => return Err(format!("{path} has a missing or invalid inline content type.")),
  }
  if let Some(text) = obj.get("text") {
    if !text.is_string() {
      return Err(format!("{path} has a non-string text value."));
    }
  }
  if let Some(styles) = obj.get("styles") {
    if !styles.is_object() {
      return Err(format!("{path} has invalid styles (expected an object)."));
    }
  }
  if let Some(props) = obj.get("props") {
    if !props.is_object() {
      return Err(format!("{path} has invalid props (expected an object)."));
    }
  }
  if let Some(href) = obj.get("href") {
    if !href.is_string() {
      return Err(format!("{path} has a non-string href."));
    }
  }
  if let Some(content) = obj.get("content") {
    if content.is_string() {
      // Plain inline content (e.g. a math inline's LaTeX source).
    } else if let Some(items) = content.as_array() {
      for (index, item) in items.iter().enumerate() {
        validate_inline_content(item, depth + 1, &format!("{path}.content[{index}]"))?;
      }
    } else if !content.is_null() {
      return Err(format!(
        "{path} has invalid inline content (expected a string or an array)."
      ));
    }
  }
  Ok(())
}

fn validate_table_content(
  value: &Map<String, Value>,
  depth: usize,
  path: &str,
) -> Result<(), String> {
  let Some(rows) = value.get("rows").and_then(Value::as_array) else {
    return Err(format!(
      "{path} has invalid table content (expected a rows array)."
    ));
  };
  for (row_index, row) in rows.iter().enumerate() {
    let Some(row_obj) = row.as_object() else {
      return Err(format!("{path}.rows[{row_index}] must be an object."));
    };
    let Some(cells) = row_obj.get("cells").and_then(Value::as_array) else {
      return Err(format!(
        "{path}.rows[{row_index}] has invalid cells (expected an array)."
      ));
    };
    for (cell_index, cell) in cells.iter().enumerate() {
      // A cell is either a bare inline-content array or a `tableCell`
      // wrapper; a bare string cell is accepted as-is.
      let items: Option<&Value> = if cell.is_array() {
        Some(cell)
      } else if let Some(cell_obj) = cell.as_object() {
        cell_obj.get("content")
      } else {
        None
      };
      match items {
        Some(v) if v.is_string() => continue,
        Some(v) => {
          let Some(inline_items) = v.as_array() else {
            return Err(format!(
              "{path}.rows[{row_index}].cells[{cell_index}] has invalid content (expected an array)."
            ));
          };
          for (item_index, item) in inline_items.iter().enumerate() {
            validate_inline_content(
              item,
              depth + 1,
              &format!(
                "{path}.rows[{row_index}].cells[{cell_index}].content[{item_index}]"
              ),
            )?;
          }
        }
        None => {
          return Err(format!(
            "{path}.rows[{row_index}].cells[{cell_index}] has invalid content (expected an array)."
          ));
        }
      }
    }
  }
  Ok(())
}

fn validate_block(value: &Value, depth: usize, path: &str) -> Result<(), String> {
  if depth > MAX_RICH_BLOCK_DEPTH {
    return Err(depth_fail());
  }
  let Some(obj) = value.as_object() else {
    return Err(format!("{path} must be a block object."));
  };
  match obj.get("type").and_then(Value::as_str) {
    Some(t) if !t.is_empty() => {}
    _ => return Err(format!("{path} has a missing or invalid block type.")),
  }
  if let Some(id) = obj.get("id") {
    if !id.is_string() {
      return Err(format!("{path} has a non-string id."));
    }
  }
  if let Some(props) = obj.get("props") {
    if !props.is_object() {
      return Err(format!("{path} has invalid props (expected an object)."));
    }
  }
  // Nesting site 1: nested blocks.
  if let Some(children) = obj.get("children") {
    if !children.is_null() {
      let Some(items) = children.as_array() else {
        return Err(format!(
          "{path} has invalid children (expected an array)."
        ));
      };
      for (index, child) in items.iter().enumerate() {
        validate_block(child, depth + 1, &format!("{path}.children[{index}]"))?;
      }
    }
  }
  if let Some(content) = obj.get("content") {
    if content.is_string() {
      // Plain content sugar and preserved unknown blocks are opaque.
    } else if let Some(items) = content.as_array() {
      for (index, item) in items.iter().enumerate() {
        validate_inline_content(item, depth + 1, &format!("{path}.content[{index}]"))?;
      }
    } else if let Some(content_obj) = content.as_object() {
      if content_obj.get("type").and_then(Value::as_str) != Some("tableContent") {
        return Err(format!(
          "{path} has invalid content (expected an array, a string, or table content)."
        ));
      }
      validate_table_content(content_obj, depth + 1, &format!("{path}.content"))?;
    } else if !content.is_null() {
      return Err(format!(
        "{path} has invalid content (expected an array, a string, or table content)."
      ));
    }
  }
  Ok(())
}

/// Validates an already-parsed value as a canonical Rich Note document.
/// Structural only: unknown block and inline types are accepted (the
/// client's `containUnknownBlocks()` output must survive every autosave
/// round-trip). Bun also detects cyclic references; a parsed JSON tree
/// cannot contain cycles, so that check has no Rust counterpart. Error
/// strings are Bun's verbatim, paths included.
pub fn validate_rich_document(value: &Value) -> Result<(), String> {
  let Some(blocks) = value.as_array() else {
    return Err("Rich Note content must be an array of blocks.".to_string());
  };
  for (index, block) in blocks.iter().enumerate() {
    validate_block(block, 1, &format!("block[{index}]"))?;
  }
  Ok(())
}

/// Parses and validates a stored or submitted Rich Note content string.
pub fn parse_rich_content(raw: &str) -> Result<(), String> {
  let Some(parsed) = parse_stored_json(raw) else {
    return Err("Rich Note content must be valid JSON.".to_string());
  };
  let result = validate_rich_document(&parsed);
  release_stored_json(parsed);
  result
}

// ---------------------------------------------------------------------------
// Diagram extraction (`diagram-extraction.ts`)
// ---------------------------------------------------------------------------

/// One diagram source on a page, addressed by traversal `index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramEntry {
  pub index: usize,
  /// Stored block id when the block carries one; absent otherwise.
  pub block_id: Option<String>,
  pub language: VisualPageDiagramLanguage,
  pub source: String,
  /// True when `source` was cut to [`MAX_TEXT_SOURCE_CHARS`].
  pub truncated: bool,
}

/// Block types carrying diagram source. `mindMap` is a read-only alias.
const DIAGRAM_BLOCK_TYPES: [&str; 2] = ["diagram", "mindMap"];

/// Joins inline content to plain text with no separator. Text nodes are
/// taken verbatim and a bare string is already plain content. Depth is
/// capped so hostile stored JSON cannot exhaust the stack through
/// nested inline arrays.
fn plain_content_to_string(content: &Value, depth: usize) -> String {
  if let Some(s) = content.as_str() {
    return s.to_string();
  }
  if depth > MAX_RICH_BLOCK_DEPTH {
    return String::new();
  }
  let Some(items) = content.as_array() else {
    return String::new();
  };
  let mut out = String::new();
  for node in items {
    if let Some(s) = node.as_str() {
      out.push_str(s);
      continue;
    }
    let Some(obj) = node.as_object() else {
      continue;
    };
    if let Some(text) = obj.get("text").and_then(Value::as_str) {
      out.push_str(text);
    }
    if let Some(nested) = obj.get("content") {
      if nested.is_array() {
        out.push_str(&plain_content_to_string(nested, depth + 1));
      }
    }
  }
  out
}

fn to_entry(
  index: usize,
  block_id: Option<String>,
  language: VisualPageDiagramLanguage,
  source: String,
) -> DiagramEntry {
  let truncated = utf16_len(&source) > MAX_TEXT_SOURCE_CHARS;
  DiagramEntry {
    index,
    block_id,
    language,
    source: if truncated {
      first_utf16_units(&source, MAX_TEXT_SOURCE_CHARS)
    } else {
      source
    },
    truncated,
  }
}

/// The one depth-first traversal shared by extraction and update. A
/// top-level block is depth 1; nothing deeper than
/// [`MAX_RICH_BLOCK_DEPTH`] is visited, and the walk stops once
/// [`MAX_VISUAL_PAGE_BLOCKS`] diagram blocks have been visited, so an
/// index the read list exposes is the only index the update path can
/// address. `visit` is called in traversal order with each diagram
/// block and its index; returning `false` stops the walk immediately
/// (the update path uses this once its target is rewritten, so that
/// block's children are not visited). Table cells are not walked.
fn walk_diagram_blocks(
  blocks: &mut [Value],
  visit: &mut dyn FnMut(&mut Value, usize) -> bool,
) {
  let mut count = 0usize;
  let mut stopped = false;
  fn walk(
    current: &mut [Value],
    depth: usize,
    count: &mut usize,
    stopped: &mut bool,
    visit: &mut dyn FnMut(&mut Value, usize) -> bool,
  ) {
    if *stopped || depth > MAX_RICH_BLOCK_DEPTH {
      return;
    }
    for block in current.iter_mut() {
      if *stopped || *count >= MAX_VISUAL_PAGE_BLOCKS {
        *stopped = true;
        return;
      }
      let Some(obj) = block.as_object_mut() else {
        continue;
      };
      let is_diagram = obj
        .get("type")
        .and_then(Value::as_str)
        .map(|t| DIAGRAM_BLOCK_TYPES.contains(&t))
        .unwrap_or(false);
      if is_diagram {
        let index = *count;
        *count += 1;
        if !visit(block, index) {
          *stopped = true;
          return;
        }
        if *count >= MAX_VISUAL_PAGE_BLOCKS {
          *stopped = true;
          return;
        }
      }
      // Re-borrow after the visit: `visit` may have mutated this block.
      let children_is_array = block
        .as_object()
        .and_then(|o| o.get("children"))
        .map(Value::is_array)
        .unwrap_or(false);
      if children_is_array {
        let children = block
          .as_object_mut()
          .and_then(|o| o.get_mut("children"))
          .and_then(Value::as_array_mut)
          .expect("children checked as array above");
        walk(children, depth + 1, count, stopped, visit);
      }
      if *stopped {
        return;
      }
    }
  }
  walk(blocks, 1, &mut count, &mut stopped, visit);
}

/// Extracts diagram sources from stored page content.
///
/// Rich pages are parsed as the canonical BlockNote JSON array only —
/// not the `{ blocks }` tolerance search extraction applies — and an
/// empty rich page (`content === ''`) reads as no diagrams. Non-empty
/// malformed rich content and malformed diagram-page content are
/// [`PageError::DiagramMalformed`] (the route answers 422) rather than
/// an empty list, so corruption is visible instead of silent. Every
/// other page type carries no diagrams.
pub fn extract_diagrams(page_type: &PageType, content: &str) -> PageResult<Vec<DiagramEntry>> {
  match page_type {
    PageType::Diagram => {
      let parsed = parse_visual_page_content(content).map_err(PageError::DiagramMalformed)?;
      Ok(parsed
        .blocks
        .iter()
        .take(MAX_VISUAL_PAGE_BLOCKS)
        .enumerate()
        .map(|(index, block)| {
          to_entry(
            index,
            Some(block.id.clone()),
            block.language,
            block.source.clone(),
          )
        })
        .collect())
    }
    PageType::Rich => {
      if content.is_empty() {
        return Ok(Vec::new());
      }
      let Some(mut data) = parse_stored_json(content) else {
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not valid JSON.".to_string(),
        ));
      };
      let Some(blocks) = data.as_array_mut() else {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not a block array.".to_string(),
        ));
      };
      let mut diagrams: Vec<DiagramEntry> = Vec::new();
      walk_diagram_blocks(blocks, &mut |block, index| {
        let block_id = block
          .as_object()
          .and_then(|o| o.get("id"))
          .and_then(Value::as_str)
          .map(str::to_string);
        let language = normalize_language(
          block
            .as_object()
            .and_then(|o| o.get("props"))
            .and_then(|p| p.as_object())
            .and_then(|o| o.get("language")),
        );
        let source = block
          .as_object()
          .and_then(|o| o.get("content"))
          .map(|c| plain_content_to_string(c, 0))
          .unwrap_or_default();
        diagrams.push(to_entry(index, block_id, language, source));
        true
      });
      release_stored_json(data);
      Ok(diagrams)
    }
    _ => Ok(Vec::new()),
  }
}

/// Parses a `:index` path parameter as a plain decimal non-negative
/// integer. Only an all-digits string is a valid address; a digit
/// string beyond the safe-integer range is still a valid integer
/// format, so it is addressed as out of range
/// ([`MAX_SAFE_INTEGER`]) rather than as malformed. Returns `None` for
/// anything else (hex, exponent, whitespace, signed forms).
pub fn parse_diagram_index(raw: &str) -> Option<usize> {
  if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
    return None;
  }
  let mut value: usize = 0;
  for b in raw.bytes() {
    let digit = (b - b'0') as usize;
    value = value
      .checked_mul(10)
      .and_then(|v| v.checked_add(digit))
      .unwrap_or(usize::MAX);
    if value > MAX_SAFE_INTEGER {
      return Some(MAX_SAFE_INTEGER);
    }
  }
  Some(value)
}

/// Rewrites one diagram source in stored page content. Pure content
/// surgery: nothing is rendered or executed, and persistence (CAS,
/// revision capture, search reindex) stays with the normal page-update
/// service path in the caller. Rich pages are walked with the same
/// traversal and caps as extraction; diagram pages go through the
/// versioned schema, so a v1 page serialises back as v2. Malformed
/// stored content is [`PageError::DiagramMalformed`], distinctly from
/// an out-of-range index ([`PageError::DiagramNotFound`]), so the route
/// can answer 422 vs 404.
pub fn update_diagram_source(
  page_type: &PageType,
  content: &str,
  index: usize,
  source: &str,
  language: Option<VisualPageDiagramLanguage>,
) -> PageResult<String> {
  match page_type {
    PageType::Diagram => {
      let parsed = parse_visual_page_content(content).map_err(PageError::DiagramMalformed)?;
      if index >= parsed.blocks.len() {
        return Err(PageError::DiagramNotFound);
      }
      let mut updated = parsed.blocks.clone();
      updated[index].source = source.to_string();
      if let Some(language) = language {
        updated[index].language = language;
      }
      let serialized = serialize_visual_page_blocks(&updated);
      // Revalidate exactly as Bun does before returning the new content.
      parse_visual_page_content(&serialized).map_err(PageError::DiagramMalformed)?;
      Ok(serialized)
    }
    PageType::Rich => {
      if content.is_empty() {
        return Err(PageError::DiagramNotFound);
      }
      let Some(mut data) = parse_stored_json(content) else {
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not valid JSON.".to_string(),
        ));
      };
      if !data.is_array() {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(
          "Stored rich content is not a block array.".to_string(),
        ));
      }
      if let Err(error) = validate_rich_document(&data) {
        release_stored_json(data);
        return Err(PageError::DiagramMalformed(error));
      }
      let mut found = false;
      {
        let blocks = data.as_array_mut().expect("array checked above");
        walk_diagram_blocks(blocks, &mut |block, diagram_index| {
          if diagram_index != index {
            return true;
          }
          let Some(obj) = block.as_object_mut() else {
            return true;
          };
          // A bare-string content stays a string; a `PlainContent[]`
          // becomes a single text node. Every other prop is preserved.
          let content_is_array = obj
            .get("content")
            .map(Value::is_array)
            .unwrap_or(false);
          if content_is_array {
            let mut text_node = Map::new();
            text_node.insert("type".to_string(), Value::String("text".to_string()));
            text_node.insert("text".to_string(), Value::String(source.to_string()));
            text_node.insert("styles".to_string(), Value::Object(Map::new()));
            obj.insert("content".to_string(), Value::Array(vec![Value::Object(text_node)]));
          } else {
            obj.insert("content".to_string(), Value::String(source.to_string()));
          }
          if let Some(language) = language {
            let language_value = Value::String(language.as_str().to_string());
            match obj.get_mut("props") {
              Some(props) if props.is_object() => {
                props
                  .as_object_mut()
                  .expect("props checked as object")
                  .insert("language".to_string(), language_value);
              }
              _ => {
                let mut props = Map::new();
                props.insert("language".to_string(), language_value);
                obj.insert("props".to_string(), Value::Object(props));
              }
            }
          }
          found = true;
          false
        });
      }
      if !found {
        release_stored_json(data);
        return Err(PageError::DiagramNotFound);
      }
      let serialized = serde_json::to_string(&data).unwrap_or_default();
      release_stored_json(data);
      Ok(serialized)
    }
    _ => Err(PageError::DiagramNotFound),
  }
}
