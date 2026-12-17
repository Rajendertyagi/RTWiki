use super::*;

/// Upper bound on diagram blocks per page (`MAX_VISUAL_PAGE_BLOCKS`).
pub const MAX_VISUAL_PAGE_BLOCKS: usize = 50;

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
pub(super) fn normalize_language(value: Option<&Value>) -> VisualPageDiagramLanguage {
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
  matches!(
    value.and_then(Value::as_str),
    Some("diagram") | Some("mindmap")
  )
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
