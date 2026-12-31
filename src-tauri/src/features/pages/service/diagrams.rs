use super::*;

enum DiagramIndexInput {
  Parsed(usize),
  Raw(String),
}

async fn edit_diagram_source_inner(
  worker: &DbWorker,
  page_id: &str,
  index_input: DiagramIndexInput,
  source: &str,
  language: Option<VisualPageDiagramLanguage>,
  version: i64,
) -> PageResult<Page> {
  if !(1..=MAX_SAFE_JS_INT).contains(&version) {
    return Err(PageError::Validation(
      "A page version is required: reload the page and try again".to_string(),
    ));
  }
  // Code-point counting, matching the route/Zod cap (Zod v4 counts
  // code points): 100000 astral characters pass on both paths.
  if source.chars().count() > MAX_TEXT_SOURCE_CHARS {
    return Err(PageError::Validation(format!(
      "source must contain at most {MAX_TEXT_SOURCE_CHARS} characters"
    )));
  }

  let page_id = page_id.to_string();
  let source = source.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_core(c, &page_id)? else {
        return Err(PageError::NotFound(page_id));
      };
      let index = match index_input {
        DiagramIndexInput::Parsed(idx) => idx,
        DiagramIndexInput::Raw(raw) => parse_diagram_index(&raw).ok_or_else(|| {
          PageError::Validation("Diagram index must be a non-negative integer".to_string())
        })?,
      };
      let new_content = update_diagram_source_content(
        &existing.page_type,
        &existing.content,
        index,
        &source,
        language,
      )?;
      if existing.version != version {
        return Err(PageError::VersionConflict {
          expected: version,
          actual: existing.version,
        });
      }
      validate_replacement_content(&existing.page_type, &new_content)?;

      let fields = UpdatePageCoreFields {
        content: Some(new_content),
        version,
        ..Default::default()
      };
      pages_crud::apply_service_page_update_core(c, existing, &fields, resolve_actor(None))
    })
  })
  .await
}

/// Rewrites one diagram source by traversal index inside a single
/// `BEGIN IMMEDIATE` transaction, sharing the authoritative `PageUpdatePlan`,
/// `version` CAS, revision capture, search reindex, and link maintenance.
/// `version` must come from the same read that produced `index`. Source only:
/// nothing is rendered or executed.
///
/// Order mirrors the route exactly: a missing page answers not-found
/// before the index is examined; malformed stored content is
/// [`PageError::DiagramMalformed`]; an out-of-range index is
/// [`PageError::DiagramNotFound`]; a stale version is
/// [`PageError::VersionConflict`] with no partial writes.
pub async fn edit_diagram_source(
  worker: &DbWorker,
  page_id: &str,
  index: usize,
  source: &str,
  language: Option<VisualPageDiagramLanguage>,
  version: i64,
) -> PageResult<Page> {
  edit_diagram_source_inner(
    worker,
    page_id,
    DiagramIndexInput::Parsed(index),
    source,
    language,
    version,
  )
  .await
}

/// Route-facing variant that parses the raw path `index` after verifying the
/// page exists, preserving exact HTTP precedence (`404` missing page → `400`
/// malformed index → `422`/`404` diagram check → `409` CAS) inside one
/// `BEGIN IMMEDIATE` transaction.
pub(crate) async fn edit_diagram_source_raw_index(
  worker: &DbWorker,
  page_id: &str,
  raw_index: &str,
  source: &str,
  language: Option<VisualPageDiagramLanguage>,
  version: i64,
) -> PageResult<Page> {
  edit_diagram_source_inner(
    worker,
    page_id,
    DiagramIndexInput::Raw(raw_index.to_string()),
    source,
    language,
    version,
  )
  .await
}
