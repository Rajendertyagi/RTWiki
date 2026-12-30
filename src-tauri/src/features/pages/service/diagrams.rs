use super::*;

/// Rewrites one diagram source by traversal index through the normal
/// page-update path, so the `version` CAS, revision capture and search
/// reindex are the shared ones. `version` must come from the same read
/// that produced `index`. Source only: nothing is rendered or executed.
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
  let Some(page) = get_page(worker, page_id).await? else {
    return Err(PageError::NotFound(page_id.to_string()));
  };
  let new_content =
    update_diagram_source_content(&page.page_type, &page.content, index, source, language)?;
  let updated = update_page(
    worker,
    page_id,
    &UpdatePageInput {
      title: None,
      content: Some(new_content),
      version,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await?;
  updated.ok_or_else(|| PageError::NotFound(page_id.to_string()))
}
