use super::*;

/// Ceiling on the `q` search term (`MAX_SEARCH_QUERY_LENGTH`,
/// `pages.ts:43`), counted in UTF-16 units like JS `.length`.
pub(super) const MAX_SEARCH_QUERY_LENGTH: usize = 200;
/// Pagination window (`pages.ts:52-55`).
pub(super) const DEFAULT_PAGE_LIMIT: i64 = 50;
pub(super) const MIN_PAGE_LIMIT: i64 = 1;
pub(super) const MAX_PAGE_LIMIT: i64 = 100;
pub(super) const MIN_PAGE_OFFSET: i64 = 0;
/// Bounded recent-operations window (`recovery.ts:11`).
pub(super) const MAX_OPERATIONS_RETURNED: i64 = 100;
/// The update schema's custom version message (`schemas/pages.ts:69`):
/// Zod answers it for a missing, non-number, non-integer or
/// below-minimum `version` alike (probed).
pub(super) const VERSION_REQUIRED_MESSAGE: &str =
  "A page version is required: reload the page and try again";

// ---------------------------------------------------------------------------
// Inline request-body schemas (exact Bun/Zod shapes from the Phase 0
// capture). utoipa's derive cannot reproduce Zod's `anyOf` nullables,
// UUID patterns or safe-integer maxima, so each body type carries a
// hand-written `PartialSchema` returning the capture schema verbatim;
// the parity tests compare the generated spec against the committed
// fixture slices field-by-field.
// ---------------------------------------------------------------------------

pub(super) const UUID_PATTERN: &str = "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$";
pub(super) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

pub(crate) fn schema_from(value: Value) -> RefOr<Schema> {
  RefOr::T(serde_json::from_value::<Schema>(value).expect("inline body schema must deserialize"))
}

pub(super) fn uuid_schema() -> Value {
  json!({"type": "string", "format": "uuid", "pattern": UUID_PATTERN})
}

pub(super) fn nullable_uuid_schema() -> Value {
  json!({"anyOf": [uuid_schema(), {"type": "null"}]})
}

pub(super) fn icon_schema() -> Value {
  json!({"anyOf": [
    {"type": "string", "enum": ["note","book","star","heart","idea","question","warning","check","code","file","folder","calendar","link","photo","music","rocket"]},
    {"type": "null"}
  ]})
}

pub(super) fn color_schema() -> Value {
  json!({"anyOf": [
    {"type": "string", "enum": ["gray","red","pink","grape","violet","blue","cyan","teal","green","lime","yellow","orange"]},
    {"type": "null"}
  ]})
}

pub(super) fn page_type_schema() -> Value {
  json!({"type": "string", "enum": ["rich","html","diagram","markdown","code","file","render"]})
}

pub(super) fn create_page_schema() -> Value {
  json!({
    "type": "object",
    "properties": {
      "title": {"type": "string", "minLength": 1, "maxLength": MAX_PAGE_TITLE_LENGTH},
      "pageType": {"default": "rich", "type": "string", "enum": ["rich","html","diagram","markdown","code","file","render"]},
      "content": {"default": "", "type": "string"},
      "parentId": nullable_uuid_schema(),
      "icon": icon_schema(),
      "color": color_schema(),
      "templateId": uuid_schema(),
      "isTemplate": {"type": "boolean"},
      "isSnippet": {"type": "boolean"}
    },
    "required": ["title"]
  })
}

pub(super) fn int_schema(minimum: i64) -> Value {
  json!({"type": "integer", "minimum": minimum, "maximum": MAX_SAFE_INTEGER})
}

/// `POST /api/pages` body (`CreatePageSchema`).
pub(super) struct CreatePageBody;
impl utoipa::PartialSchema for CreatePageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(create_page_schema())
  }
}
impl utoipa::ToSchema for CreatePageBody {}

/// `POST /api/pages/batch` body (`BatchCreatePagesSchema`).
pub(super) struct BatchCreateBody;
impl utoipa::PartialSchema for BatchCreateBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "pages": {"minItems": 1, "maxItems": MAX_BATCH_PAGES, "type": "array", "items": create_page_schema()}
      },
      "required": ["pages"]
    }))
  }
}
impl utoipa::ToSchema for BatchCreateBody {}

pub(super) fn id_list_body(max_items: usize) -> Value {
  json!({
    "type": "object",
    "properties": {
      "ids": {"minItems": 1, "maxItems": max_items, "type": "array", "items": uuid_schema()}
    },
    "required": ["ids"]
  })
}

/// `POST /api/pages/batch-delete` body (`BatchDeletePagesSchema`).
pub(super) struct BatchDeleteBody;
impl utoipa::PartialSchema for BatchDeleteBody {
  fn schema() -> RefOr<Schema> {
    schema_from(id_list_body(MAX_BATCH_DELETE_PAGES))
  }
}
impl utoipa::ToSchema for BatchDeleteBody {}

/// `POST /api/pages/batch-restore` body (`BatchRestorePagesSchema`).
pub(super) struct BatchRestoreBody;
impl utoipa::PartialSchema for BatchRestoreBody {
  fn schema() -> RefOr<Schema> {
    schema_from(id_list_body(MAX_BATCH_RESTORE_PAGES))
  }
}
impl utoipa::ToSchema for BatchRestoreBody {}

/// `POST /api/pages/batch-move` body (`BatchMovePagesSchema`).
pub(super) struct BatchMoveBody;
impl utoipa::PartialSchema for BatchMoveBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "moves": {
          "minItems": 1, "maxItems": MAX_BATCH_MOVE_PAGES, "type": "array",
          "items": {
            "type": "object",
            "properties": {
              "newParentId": nullable_uuid_schema(),
              "newPosition": int_schema(0),
              "id": uuid_schema()
            },
            "required": ["newParentId", "newPosition", "id"]
          }
        }
      },
      "required": ["moves"]
    }))
  }
}
impl utoipa::ToSchema for BatchMoveBody {}

/// `PATCH /api/pages/{id}` body (`UpdatePageSchema`).
pub(super) struct UpdatePageBody;
impl utoipa::PartialSchema for UpdatePageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "title": {"type": "string", "minLength": 1, "maxLength": MAX_PAGE_TITLE_LENGTH},
        "content": {"type": "string"},
        "version": int_schema(1),
        "icon": icon_schema(),
        "color": color_schema(),
        "isTemplate": {"type": "boolean"},
        "isSnippet": {"type": "boolean"}
      },
      "required": ["version"]
    }))
  }
}
impl utoipa::ToSchema for UpdatePageBody {}

/// `POST /api/pages/{id}/convert` body (`ConvertPageSchema`).
pub(super) struct ConvertPageBody;
impl utoipa::PartialSchema for ConvertPageBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "targetType": page_type_schema(),
        "expectedVersion": int_schema(1)
      },
      "required": ["targetType", "expectedVersion"]
    }))
  }
}
impl utoipa::ToSchema for ConvertPageBody {}

/// `POST /api/pages/{id}/move` body (`PageMoveSchema`).
pub(super) struct PageMoveBody;
impl utoipa::PartialSchema for PageMoveBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "newParentId": nullable_uuid_schema(),
        "newPosition": int_schema(0)
      },
      "required": ["newParentId", "newPosition"]
    }))
  }
}
impl utoipa::ToSchema for PageMoveBody {}

/// `PATCH /api/pages/{id}/diagrams/{index}` body
/// (`UpdateDiagramSourceSchema`, `schemas/pages.ts:150-157`).
pub(super) struct UpdateDiagramSourceBody;
impl utoipa::PartialSchema for UpdateDiagramSourceBody {
  fn schema() -> RefOr<Schema> {
    schema_from(json!({
      "type": "object",
      "properties": {
        "version": int_schema(1),
        "source": {"type": "string", "maxLength": MAX_TEXT_SOURCE_CHARS},
        "language": {"type": "string", "enum": ["mermaid", "plantuml", "graphviz"]}
      },
      "required": ["version", "source"]
    }))
  }
}
impl utoipa::ToSchema for UpdateDiagramSourceBody {}

// ---------------------------------------------------------------------------
// Query parsing (Hono `c.req.query` semantics: first value wins,
// `+` decodes to space, malformed escapes stay literal)
// ---------------------------------------------------------------------------
