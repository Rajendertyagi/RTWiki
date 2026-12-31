use super::*;
use crate::features::pages::models::extract_page_links;
use crate::features::pages::preview::extract_page_preview_text;

const REPAIR_PREVIEW_SQL: &str = concat!(
  "UPDATE pages SET preview_text = ? WHERE id = ? AND version = ? RETURNING ",
  page_columns!()
);

const QUERY_SEARCH_TITLE_SQL: &str = "SELECT title FROM search_index WHERE page_id = ?";
const QUERY_SEARCH_ROW_SQL: &str = "SELECT title, content FROM search_index WHERE page_id = ?";
const CONDITIONAL_UPSERT_SEARCH_SQL: &str = "\
  INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?) \
  ON CONFLICT(page_id) DO UPDATE \
  SET title = excluded.title, content = excluded.content \
  WHERE search_index.title IS NOT excluded.title OR search_index.content IS NOT excluded.content";
const UPDATE_SEARCH_TITLE_ONLY_SQL: &str =
  "UPDATE search_index SET title = ? WHERE page_id = ? AND title IS NOT ?";

/// Fields for [`update_page_core`] (Bun's `fields` object). `version`
/// is the version the writer read — required, there is no unguarded
/// write. `icon`/`color`: outer `None` = omitted (untouched), inner
/// `None` = clear to unset.
#[derive(Debug, Clone, Default)]
pub struct UpdatePageCoreFields {
  pub title: Option<String>,
  pub content: Option<String>,
  pub page_type: Option<PageType>,
  pub search_content: Option<String>,
  pub icon: Option<Option<NoteIcon>>,
  pub color: Option<Option<NoteColor>>,
  pub is_template: Option<bool>,
  pub is_snippet: Option<bool>,
  pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SearchIndexAction {
  None,
  Upsert { title: String, content: String },
  UpdateTitleOnly { title: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DerivedRepairPlan {
  pub preview_text: Option<String>,
  pub search_index: SearchIndexAction,
  pub outgoing_links: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageMutationPlan {
  pub title: Option<String>,
  pub content: Option<String>,
  pub page_type: Option<PageType>,
  pub preview_text: Option<String>,
  pub icon: Option<Option<NoteIcon>>,
  pub color: Option<Option<NoteColor>>,
  pub is_template: Option<bool>,
  pub is_snippet: Option<bool>,
  pub search_index: SearchIndexAction,
  pub outgoing_links: Option<Vec<String>>,
}

/// Authoritative update plan computed once per write inside `BEGIN IMMEDIATE`
/// and consumed directly during execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageUpdatePlan {
  Noop,
  RepairDerived(DerivedRepairPlan),
  Mutate(PageMutationPlan),
}

pub(crate) enum SearchPlanStrategy<F> {
  /// Repository-direct semantics: `fields.search_content` when supplied,
  /// else legacy stored-content fallback on mutations; on unchanged saves
  /// with `search_content: None`, never overwrites an existing extracted
  /// `search_index.content`.
  RepoDirect,
  /// Service semantics: lazily computes canonical extracted search text
  /// only when the plan actually requires it.
  ServiceExtract(F),
}

fn query_search_index_title(conn: &mut Connection, id: &str) -> PageResult<Option<String>> {
  let mut stmt = conn.prepare_cached(QUERY_SEARCH_TITLE_SQL)?;
  let row = stmt
    .query_row(params![id], |r| r.get::<_, String>(0))
    .optional()?;
  Ok(row)
}

fn query_search_index_row(conn: &mut Connection, id: &str) -> PageResult<Option<(String, String)>> {
  let mut stmt = conn.prepare_cached(QUERY_SEARCH_ROW_SQL)?;
  let row = stmt
    .query_row(params![id], |r| {
      Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })
    .optional()?;
  Ok(row)
}

fn apply_search_index_action(
  conn: &mut Connection,
  id: &str,
  action: &SearchIndexAction,
) -> PageResult<()> {
  match action {
    SearchIndexAction::None => Ok(()),
    SearchIndexAction::Upsert { title, content } => {
      conn
        .prepare_cached(CONDITIONAL_UPSERT_SEARCH_SQL)?
        .execute(params![id, title, content])?;
      Ok(())
    }
    SearchIndexAction::UpdateTitleOnly { title } => {
      conn
        .prepare_cached(UPDATE_SEARCH_TITLE_ONLY_SQL)?
        .execute(params![title, id, title])?;
      Ok(())
    }
  }
}

fn compute_outgoing_links_diff(
  conn: &mut Connection,
  page_id: &str,
  effective_type: PageType,
  effective_content: &str,
) -> PageResult<Option<Vec<String>>> {
  let mut expected = if effective_type == PageType::Rich {
    extract_page_links(effective_content)
  } else {
    Vec::new()
  };
  expected.sort_unstable();
  let stored = list_outgoing_link_targets_core(conn, page_id)?;
  if expected == stored {
    Ok(None)
  } else {
    Ok(Some(expected))
  }
}

/// Computes the single authoritative [`PageUpdatePlan`] against an already-loaded
/// living `existing` page whose version has already been verified.
pub(crate) fn plan_page_update_core<F>(
  conn: &mut Connection,
  existing: &Page,
  fields: &UpdatePageCoreFields,
  search_strategy: SearchPlanStrategy<F>,
  check_outgoing_links: bool,
) -> PageResult<PageUpdatePlan>
where
  F: FnOnce(&mut Connection, PageType, &str) -> PageResult<String>,
{
  let any_page_column_supplied = fields.title.is_some()
    || fields.content.is_some()
    || fields.page_type.is_some()
    || fields.icon.is_some()
    || fields.color.is_some()
    || fields.is_template.is_some()
    || fields.is_snippet.is_some();

  if !any_page_column_supplied {
    return Ok(PageUpdatePlan::Noop);
  }

  let changed_title = fields
    .title
    .as_ref()
    .filter(|t| t.as_str() != existing.title.as_str())
    .cloned();
  let changed_content = fields
    .content
    .as_ref()
    .filter(|c| c.as_str() != existing.content.as_str())
    .cloned();
  let changed_page_type = fields.page_type.filter(|pt| *pt != existing.page_type);
  let changed_icon = fields.icon.filter(|i| *i != existing.icon);
  let changed_color = fields.color.filter(|c| *c != existing.color);
  let changed_is_template = fields.is_template.filter(|b| *b != existing.is_template);
  let changed_is_snippet = fields.is_snippet.filter(|b| *b != existing.is_snippet);

  let any_page_column_changed = changed_title.is_some()
    || changed_content.is_some()
    || changed_page_type.is_some()
    || changed_icon.is_some()
    || changed_color.is_some()
    || changed_is_template.is_some()
    || changed_is_snippet.is_some();

  let effective_type = changed_page_type.unwrap_or(existing.page_type);
  let effective_title = changed_title.as_deref().unwrap_or(&existing.title);
  let effective_content = changed_content.as_deref().unwrap_or(&existing.content);

  let preview_text = if fields.content.is_some() || fields.page_type.is_some() {
    let expected = extract_page_preview_text(effective_type, effective_content);
    if expected != existing.preview {
      Some(expected)
    } else {
      None
    }
  } else {
    None
  };

  let outgoing_links = if check_outgoing_links && fields.content.is_some() {
    compute_outgoing_links_diff(conn, &existing.id, effective_type, effective_content)?
  } else {
    None
  };

  if !any_page_column_changed {
    let search_index = if fields.content.is_some()
      || fields.page_type.is_some()
      || fields.search_content.is_some()
    {
      match search_strategy {
        SearchPlanStrategy::ServiceExtract(extract) => {
          let expected = extract(conn, existing.page_type, &existing.content)?;
          let current = query_search_index_row(conn, &existing.id)?;
          if current.as_ref().map(|(t, c)| (t.as_str(), c.as_str()))
            == Some((existing.title.as_str(), expected.as_str()))
          {
            SearchIndexAction::None
          } else {
            SearchIndexAction::Upsert {
              title: existing.title.clone(),
              content: expected,
            }
          }
        }
        SearchPlanStrategy::RepoDirect => {
          if let Some(explicit) = &fields.search_content {
            let current = query_search_index_row(conn, &existing.id)?;
            if current.as_ref().map(|(t, c)| (t.as_str(), c.as_str()))
              == Some((existing.title.as_str(), explicit.as_str()))
            {
              SearchIndexAction::None
            } else {
              SearchIndexAction::Upsert {
                title: existing.title.clone(),
                content: explicit.clone(),
              }
            }
          } else {
            // Preserve valid service-extracted `search_index.content` on unchanged
            // repo-direct saves when `search_content` is omitted.
            match query_search_index_title(conn, &existing.id)? {
              None => SearchIndexAction::Upsert {
                title: existing.title.clone(),
                content: existing.content.clone(),
              },
              Some(stored_title) if stored_title != existing.title => {
                SearchIndexAction::UpdateTitleOnly {
                  title: existing.title.clone(),
                }
              }
              Some(_) => SearchIndexAction::None,
            }
          }
        }
      }
    } else if fields.title.is_some() {
      // Explicitly limited scope on unchanged title-only saves: check row
      // existence and title match without re-extracting large document bodies.
      match query_search_index_title(conn, &existing.id)? {
        None => {
          let content = match search_strategy {
            SearchPlanStrategy::ServiceExtract(extract) => {
              extract(conn, existing.page_type, &existing.content)?
            }
            SearchPlanStrategy::RepoDirect => existing.content.clone(),
          };
          SearchIndexAction::Upsert {
            title: existing.title.clone(),
            content,
          }
        }
        Some(stored_title) if stored_title != existing.title => {
          SearchIndexAction::UpdateTitleOnly {
            title: existing.title.clone(),
          }
        }
        Some(_) => SearchIndexAction::None,
      }
    } else {
      SearchIndexAction::None
    };

    if preview_text.is_none() && search_index == SearchIndexAction::None && outgoing_links.is_none()
    {
      return Ok(PageUpdatePlan::Noop);
    }

    return Ok(PageUpdatePlan::RepairDerived(DerivedRepairPlan {
      preview_text,
      search_index,
      outgoing_links,
    }));
  }

  let search_index = match search_strategy {
    SearchPlanStrategy::ServiceExtract(extract) => {
      let expected = extract(conn, effective_type, effective_content)?;
      SearchIndexAction::Upsert {
        title: effective_title.to_string(),
        content: expected,
      }
    }
    SearchPlanStrategy::RepoDirect => {
      let expected = fields
        .search_content
        .clone()
        .unwrap_or_else(|| effective_content.to_string());
      SearchIndexAction::Upsert {
        title: effective_title.to_string(),
        content: expected,
      }
    }
  };

  Ok(PageUpdatePlan::Mutate(PageMutationPlan {
    title: changed_title,
    content: changed_content,
    page_type: changed_page_type,
    preview_text,
    icon: changed_icon,
    color: changed_color,
    is_template: changed_is_template,
    is_snippet: changed_is_snippet,
    search_index,
    outgoing_links,
  }))
}

fn disambiguate_missing_cas_row(
  conn: &mut Connection,
  id: &str,
  expected_version: i64,
) -> PageError {
  match get_page_core(conn, id) {
    Ok(Some(current)) => PageError::VersionConflict {
      expected: expected_version,
      actual: current.version,
    },
    Ok(None) => PageError::Database(CoreError::IntegrityFailed(format!(
      "page {id} disappeared inside active update transaction"
    ))),
    Err(err) => err,
  }
}

/// Executes a precomputed [`PageUpdatePlan`] against `existing` inside the
/// caller's transaction with zero redundant document reads.
pub(crate) fn execute_page_update_plan_core(
  conn: &mut Connection,
  existing: &Page,
  plan: &PageUpdatePlan,
) -> PageResult<Page> {
  match plan {
    PageUpdatePlan::Noop => Ok(existing.clone()),
    PageUpdatePlan::RepairDerived(repair) => {
      let page = if let Some(preview_text) = &repair.preview_text {
        let returned = {
          let mut stmt = conn.prepare_cached(REPAIR_PREVIEW_SQL)?;
          stmt
            .query_row(
              params![preview_text, existing.id, existing.version],
              |row| Ok(row_to_page(row)),
            )
            .optional()?
            .transpose()?
        };
        match returned {
          Some(updated) => updated,
          None => {
            return Err(disambiguate_missing_cas_row(
              conn,
              &existing.id,
              existing.version,
            ));
          }
        }
      } else {
        existing.clone()
      };
      apply_search_index_action(conn, &existing.id, &repair.search_index)?;
      if let Some(links) = &repair.outgoing_links {
        replace_outgoing_links_core(conn, &existing.id, links)?;
      }
      Ok(page)
    }
    PageUpdatePlan::Mutate(mutation) => {
      let next_version = checked_next_version(existing.version)?;
      let mut sets: Vec<&'static str> = Vec::with_capacity(10);
      let mut values: Vec<SqlValue> = Vec::with_capacity(12);

      if let Some(title) = &mutation.title {
        sets.push("title = ?");
        values.push(SqlValue::Text(title.clone()));
      }
      if let Some(content) = &mutation.content {
        sets.push("content = ?");
        values.push(SqlValue::Text(content.clone()));
      }
      if let Some(page_type) = &mutation.page_type {
        sets.push("page_type = ?");
        values.push(SqlValue::Text(page_type.as_str().to_string()));
      }
      if let Some(preview_text) = &mutation.preview_text {
        sets.push("preview_text = ?");
        values.push(SqlValue::Text(preview_text.clone()));
      }
      if let Some(icon) = &mutation.icon {
        sets.push("icon = ?");
        values.push(match icon {
          Some(i) => SqlValue::Text(i.as_str().to_string()),
          None => SqlValue::Null,
        });
      }
      if let Some(color) = &mutation.color {
        sets.push("color = ?");
        values.push(match color {
          Some(c) => SqlValue::Text(c.as_str().to_string()),
          None => SqlValue::Null,
        });
      }
      if let Some(is_template) = mutation.is_template {
        sets.push("is_template = ?");
        values.push(SqlValue::Integer(if is_template { 1 } else { 0 }));
      }
      if let Some(is_snippet) = mutation.is_snippet {
        sets.push("is_snippet = ?");
        values.push(SqlValue::Integer(if is_snippet { 1 } else { 0 }));
      }

      sets.push("updated_at = ?");
      values.push(SqlValue::Text(now_iso()));
      sets.push("version = ?");
      values.push(SqlValue::Integer(next_version));
      values.push(SqlValue::Text(existing.id.clone()));
      values.push(SqlValue::Integer(existing.version));

      let sql = format!(
        "UPDATE pages SET {} WHERE id = ? AND version = ? RETURNING {}",
        sets.join(", "),
        page_columns!()
      );
      // Dynamic SQL: the SET list is assembled from the changed fields, so
      // caching would only churn the 64-slot LRU of fixed hot statements.
      let returned = conn
        .prepare(&sql)?
        .query_row(rusqlite::params_from_iter(values), |row| {
          Ok(row_to_page(row))
        })
        .optional()?
        .transpose()?;
      let updated = match returned {
        Some(page) => page,
        None => {
          return Err(disambiguate_missing_cas_row(
            conn,
            &existing.id,
            existing.version,
          ));
        }
      };

      apply_search_index_action(conn, &existing.id, &mutation.search_index)?;
      if let Some(links) = &mutation.outgoing_links {
        replace_outgoing_links_core(conn, &existing.id, links)?;
      }
      Ok(updated)
    }
  }
}

/// Applies a partial update guarded by an optimistic lock. Version validation
/// runs before any no-op short-circuit; unchanged updates perform zero page
/// mutations (repairing stale in-scope derived stores without incrementing
/// `version` or `updated_at`), and actual mutations update only changed
/// columns via `UPDATE … WHERE id = ? AND version = ? RETURNING …`.
/// Caller owns the transaction.
pub fn update_page_core(
  conn: &mut Connection,
  id: &str,
  fields: &UpdatePageCoreFields,
) -> PageResult<Option<Page>> {
  if !(1..=MAX_SAFE_JS_INT).contains(&fields.version) {
    return Err(PageError::Validation(
      "A page version is required: reload the page and try again".to_string(),
    ));
  }
  let Some(existing) = get_page_core(conn, id)? else {
    return Ok(None);
  };
  if existing.version != fields.version {
    return Err(PageError::VersionConflict {
      expected: fields.version,
      actual: existing.version,
    });
  }
  let plan = plan_page_update_core(
    conn,
    &existing,
    fields,
    SearchPlanStrategy::<fn(&mut Connection, PageType, &str) -> PageResult<String>>::RepoDirect,
    false,
  )?;
  let updated = execute_page_update_plan_core(conn, &existing, &plan)?;
  Ok(Some(updated))
}

/// Transactional CAS update (Bun `updatePage` wrapper).
pub fn update_page<'a>(
  worker: &'a DbWorker,
  id: &str,
  fields: UpdatePageCoreFields,
) -> impl std::future::Future<Output = PageResult<Option<Page>>> + Send + 'a {
  let id = id.to_string();
  async move {
    run(worker, move |conn| {
      with_immediate_tx(conn, |c| update_page_core(c, &id, &fields))
    })
    .await
  }
}
