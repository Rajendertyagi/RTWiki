use super::*;

pub(super) fn validate_title(title: &str) -> Result<(), PageError> {
  // Zod v4 counts code points here (probed Round B/C: 200 astral
  // characters pass), unlike the JS `.length` caps in search extraction.
  let len = title.chars().count();
  if !(1..=MAX_PAGE_TITLE_LENGTH).contains(&len) {
    return Err(PageError::Validation(format!(
      "title must be between 1 and {MAX_PAGE_TITLE_LENGTH} characters"
    )));
  }
  Ok(())
}

fn validate_optional_uuid(value: &Option<String>, field: &str) -> Result<(), PageError> {
  if let Some(v) = value {
    if !is_schema_uuid(v) {
      return Err(PageError::Validation(format!(
        "{field} must be a valid UUID"
      )));
    }
  }
  Ok(())
}

fn validate_version(version: i64) -> Result<(), PageError> {
  if !(1..=MAX_SAFE_JS_INT).contains(&version) {
    // Bun's Zod schema carries this exact message for a missing/invalid
    // version token; the Rust type makes "missing" unrepresentable, so
    // out-of-range values reuse it.
    return Err(PageError::Validation(
      "A page version is required: reload the page and try again".to_string(),
    ));
  }
  Ok(())
}

/// `CreatePageSchema`: title 1–200, `pageType` defaults to `rich`,
/// `content` defaults to `''`, optional parent (UUID), optional identity,
/// optional template source (UUID), optional template/snippet flags.
/// Existence/trash/flag checks for `parent_id`/`template_id` happen
/// inside the creation transaction (service layer, Round B), not here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CreatePageInput {
  pub title: String,
  #[serde(default)]
  #[ts(as = "Option<PageType>", optional)]
  pub page_type: PageType,
  #[serde(default)]
  #[ts(as = "Option<String>", optional)]
  pub content: String,
  /// Optional parent; omitted/NULL creates a root page.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional = nullable)]
  pub parent_id: Option<String>,
  /// Optional per-page icon; omitted/NULL leaves it unset.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional = nullable)]
  pub icon: Option<NoteIcon>,
  /// Optional per-page colour; omitted/NULL leaves it unset.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional = nullable)]
  pub color: Option<NoteColor>,
  /// Optional user-template page to copy verbatim on create (ADR-037).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub template_id: Option<String>,
  /// Marks the new page as a user-defined template.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub is_template: Option<bool>,
  /// Marks the new page as a snippet.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub is_snippet: Option<bool>,
}

impl CreatePageInput {
  /// Schema-level validation (title length, UUID shapes). Enum fields
  /// are valid by construction in Rust; their string-level guards are
  /// [`is_page_type`]/[`is_note_icon`]/[`is_note_color`] for untyped
  /// boundaries (Phase 4 JSON).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_title(&self.title)?;
    validate_optional_uuid(&self.parent_id, "parentId")?;
    validate_optional_uuid(&self.template_id, "templateId")?;
    Ok(())
  }
}

/// Deserializes a double-option field (`Option<Option<T>>`) preserving the
/// three-way distinction plain serde collapses: an omitted key never reaches
/// this function (the field's `#[serde(default)]` yields the outer `None`,
/// "untouched"), a present JSON `null` yields `Some(None)` ("clear"), and a
/// present value yields `Some(Some(v))` ("set"). Bun's Zod schema
/// (`icon: NoteIconSchema.nullable().optional()`) makes exactly this
/// distinction, and the update service relies on it.
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
  D: serde::Deserializer<'de>,
  T: Deserialize<'de>,
{
  let inner = Option::<T>::deserialize(deserializer)?;
  Ok(Some(inner))
}

/// `UpdatePageSchema`: optional title/content, REQUIRED optimistic-lock
/// `version` (int ≥ 1, never defaulted), optional identity where `null`
/// clears and omitted leaves untouched, optional template/snippet flags.
/// `pageType` and hierarchy are deliberately absent — type changes go
/// through conversion and moves through the move endpoint (Round B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePageInput {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub title: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub content: Option<String>,
  /// The page version the writer last read. Required.
  pub version: i64,
  /// `None` (omitted) leaves untouched; `Some(None)` (JSON null) clears.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    deserialize_with = "deserialize_double_option"
  )]
  #[ts(as = "Option<NoteIcon>", optional = nullable)]
  pub icon: Option<Option<NoteIcon>>,
  /// `None` (omitted) leaves untouched; `Some(None)` (JSON null) clears.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    deserialize_with = "deserialize_double_option"
  )]
  #[ts(as = "Option<NoteColor>", optional = nullable)]
  pub color: Option<Option<NoteColor>>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub is_template: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub is_snippet: Option<bool>,
}

impl UpdatePageInput {
  /// Schema-level validation (title length when present, version ≥ 1).
  pub fn validate(&self) -> Result<(), PageError> {
    if let Some(title) = &self.title {
      validate_title(title)?;
    }
    validate_version(self.version)
  }

  /// True when no field would change (Bun's service no-op check).
  pub fn is_noop(&self) -> bool {
    self.title.is_none()
      && self.content.is_none()
      && self.icon.is_none()
      && self.color.is_none()
      && self.is_template.is_none()
      && self.is_snippet.is_none()
  }
}

/// `ConvertPageSchema`: target type plus the version-checked token.
/// The allowed source/target pairs are owned by the service (Round B),
/// not by this schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConvertPageInput {
  pub target_type: PageType,
  pub expected_version: i64,
}

impl ConvertPageInput {
  /// Schema-level validation (expected version ≥ 1).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_version(self.expected_version)
  }
}

/// `PageMoveSchema`: `newParentId` (UUID or null, required key) and
/// `newPosition` (final zero-based index after removal from origin;
/// oversized values clamp in the repository, negative/non-integer are
/// rejected here).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageMoveInput {
  /// Destination parent; `None` (JSON null) moves to the root level.
  pub new_parent_id: Option<String>,
  pub new_position: i64,
}

impl PageMoveInput {
  /// Schema-level validation (parent UUID when present, position in `0..=MAX_SAFE_JS_INT`).
  pub fn validate(&self) -> Result<(), PageError> {
    validate_optional_uuid(&self.new_parent_id, "newParentId")?;
    if self.new_position < 0 {
      return Err(PageError::Validation(
        "newPosition must be greater than or equal to 0".to_string(),
      ));
    }
    if self.new_position > MAX_SAFE_JS_INT {
      return Err(PageError::Validation(format!(
        "newPosition must be less than or equal to {MAX_SAFE_JS_INT}"
      )));
    }
    Ok(())
  }
}

/// `BatchCreatePagesSchema`: 1–[`MAX_BATCH_PAGES`] items, each validated
/// with the very same rules as single create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BatchCreatePagesInput {
  pub pages: Vec<CreatePageInput>,
}

impl BatchCreatePagesInput {
  /// Count ceiling plus per-item validation.
  pub fn validate(&self) -> Result<(), PageError> {
    if self.pages.is_empty() || self.pages.len() > MAX_BATCH_PAGES {
      return Err(PageError::Validation(format!(
        "pages must contain between 1 and {MAX_BATCH_PAGES} items"
      )));
    }
    for page in &self.pages {
      page.validate()?;
    }
    Ok(())
  }
}

/// `BatchDeletePagesSchema`: 1–[`MAX_BATCH_DELETE_PAGES`] UUIDs.
/// Unknown/already-trashed ids are a service concern (skipped), not
/// schema validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BatchDeletePagesInput {
  pub ids: Vec<String>,
}

impl BatchDeletePagesInput {
  /// Count ceiling plus per-id UUID validation.
  pub fn validate(&self) -> Result<(), PageError> {
    validate_id_list(&self.ids, MAX_BATCH_DELETE_PAGES, "ids")
  }
}

/// `BatchRestorePagesSchema`: 1–[`MAX_BATCH_RESTORE_PAGES`] UUIDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct BatchRestorePagesInput {
  pub ids: Vec<String>,
}

impl BatchRestorePagesInput {
  /// Count ceiling plus per-id UUID validation.
  pub fn validate(&self) -> Result<(), PageError> {
    validate_id_list(&self.ids, MAX_BATCH_RESTORE_PAGES, "ids")
  }
}

fn validate_id_list(ids: &[String], max: usize, field: &str) -> Result<(), PageError> {
  if ids.is_empty() || ids.len() > max {
    return Err(PageError::Validation(format!(
      "{field} must contain between 1 and {max} items"
    )));
  }
  for id in ids {
    if !is_schema_uuid(id) {
      return Err(PageError::Validation(format!(
        "{field} entries must be valid UUIDs"
      )));
    }
  }
  Ok(())
}

/// One item of `BatchMovePagesSchema`: a single move plus its page id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BatchMovePageInput {
  pub id: String,
  pub new_parent_id: Option<String>,
  pub new_position: i64,
}

impl BatchMovePageInput {
  /// Schema-level validation (page/parent UUIDs, position ≥ 0).
  pub fn validate(&self) -> Result<(), PageError> {
    if !is_schema_uuid(&self.id) {
      return Err(PageError::Validation("id must be a valid UUID".to_string()));
    }
    PageMoveInput {
      new_parent_id: self.new_parent_id.clone(),
      new_position: self.new_position,
    }
    .validate()
  }
}

/// `BatchMovePagesSchema`: 1–[`MAX_BATCH_MOVE_PAGES`] moves committed in
/// ONE transaction by the service (Round B); all-or-nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BatchMovePagesInput {
  pub moves: Vec<BatchMovePageInput>,
  /// When true (default), drops any move whose page is a descendant of another
  /// moved page so the ancestor carries its subtree (drag-and-drop / paste).
  /// When false, applies every explicitly requested move in order inside one
  /// transaction (keyboard indent/outdent).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  #[ts(optional)]
  pub preserve_subtrees: Option<bool>,
}

impl BatchMovePagesInput {
  /// Count ceiling plus per-item validation.
  pub fn validate(&self) -> Result<(), PageError> {
    if self.moves.is_empty() || self.moves.len() > MAX_BATCH_MOVE_PAGES {
      return Err(PageError::Validation(format!(
        "moves must contain between 1 and {MAX_BATCH_MOVE_PAGES} items"
      )));
    }
    for mv in &self.moves {
      mv.validate()?;
    }
    Ok(())
  }
}

// ---------------------------------------------------------------------------
// Internal page links (`schemas/page-links.ts`)
// ---------------------------------------------------------------------------
