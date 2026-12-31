use super::*;
use crate::features::pages::models::extract_page_links;
use crate::features::pages::preview::extract_page_preview_text;
use rusqlite::ToSql;
use std::borrow::Cow;

const REPAIR_PREVIEW_SQL: &str =
  "UPDATE pages SET preview_text = ? WHERE id = ? AND version = ? RETURNING 1";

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
pub(crate) enum SearchIndexAction<'a> {
  None,
  Upsert {
    title: &'a str,
    content: Cow<'a, str>,
  },
  UpdateTitleOnly {
    title: &'a str,
  },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DerivedRepairPlan<'a> {
  pub preview_text: Option<String>,
  pub search_index: SearchIndexAction<'a>,
  pub outgoing_links: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageMutationPlan<'a> {
  pub title: Option<&'a str>,
  pub content: Option<&'a str>,
  pub page_type: Option<PageType>,
  pub preview_text: Option<String>,
  pub icon: Option<Option<NoteIcon>>,
  pub color: Option<Option<NoteColor>>,
  pub is_template: Option<bool>,
  pub is_snippet: Option<bool>,
  pub search_index: SearchIndexAction<'a>,
  pub outgoing_links: Option<Vec<String>>,
}

/// Authoritative update plan computed once per write inside `BEGIN IMMEDIATE`
/// and consumed directly during execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageUpdatePlan<'a> {
  Noop,
  RepairDerived(DerivedRepairPlan<'a>),
  Mutate(PageMutationPlan<'a>),
}
pub(crate) enum SearchPlanStrategy<F> {
  /// Repository-direct semantics: `fields.search_content` when supplied; on
  /// content/`page_type` mutations falls back to `effective_content`; when
  /// content/`page_type` are unchanged and `search_content` is `None`, never
  /// overwrites an existing service-extracted `search_index.content`.
  RepoDirect,
  /// Service semantics: lazily computes canonical extracted search text
  /// only when the plan actually requires it.
  ServiceExtract(F),
}

type NoExtract = fn(&mut Connection, PageType, &str) -> PageResult<String>;

impl SearchPlanStrategy<NoExtract> {
  pub(crate) fn repo_direct() -> Self {
    Self::RepoDirect
  }
}

fn query_search_index_title(conn: &mut Connection, id: &str) -> PageResult<Option<String>> {
  Ok(
    conn
      .prepare_cached(QUERY_SEARCH_TITLE_SQL)?
      .query_row(params![id], |r| r.get::<_, String>(0))
      .optional()?,
  )
}

fn query_search_index_row(conn: &mut Connection, id: &str) -> PageResult<Option<(String, String)>> {
  Ok(
    conn
      .prepare_cached(QUERY_SEARCH_ROW_SQL)?
      .query_row(params![id], |r| Ok((r.get(0)?, r.get(1)?)))
      .optional()?,
  )
}

fn apply_search_index_action(
  conn: &mut Connection,
  id: &str,
  action: &SearchIndexAction<'_>,
) -> PageResult<()> {
  match action {
    SearchIndexAction::None => Ok(()),
    SearchIndexAction::Upsert { title, content } => {
      conn
        .prepare_cached(CONDITIONAL_UPSERT_SEARCH_SQL)?
        .execute(params![id, *title, content.as_ref()])?;
      Ok(())
    }
    SearchIndexAction::UpdateTitleOnly { title } => {
      conn
        .prepare_cached(UPDATE_SEARCH_TITLE_ONLY_SQL)?
        .execute(params![*title, id, *title])?;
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
pub(crate) fn plan_page_update_core<'a, F>(
  conn: &mut Connection,
  existing: &'a Page,
  fields: &'a UpdatePageCoreFields,
  search_strategy: SearchPlanStrategy<F>,
  check_outgoing_links: bool,
) -> PageResult<PageUpdatePlan<'a>>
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

  let changed_title = fields.title.as_deref().filter(|&t| t != existing.title);
  let changed_content = fields.content.as_deref().filter(|&c| c != existing.content);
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
  let effective_title = changed_title.unwrap_or(&existing.title);
  let effective_content = changed_content.unwrap_or(&existing.content);

  let preview_text = (fields.content.is_some() || fields.page_type.is_some())
    .then(|| extract_page_preview_text(effective_type, effective_content))
    .filter(|p| p != &existing.preview);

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
      let expected_content = match search_strategy {
        SearchPlanStrategy::ServiceExtract(extract) => Some(Cow::Owned(extract(
          conn,
          existing.page_type,
          &existing.content,
        )?)),
        SearchPlanStrategy::RepoDirect => fields.search_content.as_deref().map(Cow::Borrowed),
      };
      if let Some(expected) = expected_content {
        let current = query_search_index_row(conn, &existing.id)?;
        if current.as_ref().map(|(t, c)| (t.as_str(), c.as_str()))
          == Some((existing.title.as_str(), expected.as_ref()))
        {
          SearchIndexAction::None
        } else {
          SearchIndexAction::Upsert {
            title: &existing.title,
            content: expected,
          }
        }
      } else {
        plan_title_preserving_search(
          conn,
          existing,
          &existing.title,
          SearchPlanStrategy::repo_direct(),
          false,
        )?
      }
    } else if fields.title.is_some() {
      // Explicitly limited scope on unchanged title-only saves: check row
      // existence and title match without re-extracting large document bodies.
      plan_title_preserving_search(conn, existing, &existing.title, search_strategy, false)?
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

  let search_index = if changed_content.is_some()
    || changed_page_type.is_some()
    || fields.search_content.is_some()
  {
    match search_strategy {
      SearchPlanStrategy::ServiceExtract(extract) => SearchIndexAction::Upsert {
        title: effective_title,
        content: Cow::Owned(extract(conn, effective_type, effective_content)?),
      },
      SearchPlanStrategy::RepoDirect => SearchIndexAction::Upsert {
        title: effective_title,
        content: Cow::Borrowed(
          fields
            .search_content
            .as_deref()
            .unwrap_or(effective_content),
        ),
      },
    }
  } else if changed_title.is_some() {
    // Preserve extracted `search_index.content` on title-only mutations;
    // repair with full upsert only if the search row is missing.
    plan_title_preserving_search(conn, existing, effective_title, search_strategy, true)?
  } else {
    // Metadata-only mutation (icon/color/is_template/is_snippet): search index untouched.
    SearchIndexAction::None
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

fn plan_title_preserving_search<'a, F>(
  conn: &mut Connection,
  existing: &'a Page,
  effective_title: &'a str,
  search_strategy: SearchPlanStrategy<F>,
  title_changed: bool,
) -> PageResult<SearchIndexAction<'a>>
where
  F: FnOnce(&mut Connection, PageType, &str) -> PageResult<String>,
{
  match query_search_index_title(conn, &existing.id)? {
    None => {
      let content = match search_strategy {
        SearchPlanStrategy::ServiceExtract(extract) => {
          Cow::Owned(extract(conn, existing.page_type, &existing.content)?)
        }
        SearchPlanStrategy::RepoDirect => Cow::Borrowed(existing.content.as_str()),
      };
      Ok(SearchIndexAction::Upsert {
        title: effective_title,
        content,
      })
    }
    Some(stored_title) if title_changed || stored_title != effective_title => {
      Ok(SearchIndexAction::UpdateTitleOnly {
        title: effective_title,
      })
    }
    Some(_) => Ok(SearchIndexAction::None),
  }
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
  plan: &PageUpdatePlan<'_>,
) -> PageResult<Page> {
  match plan {
    PageUpdatePlan::Noop => Ok(existing.clone()),
    PageUpdatePlan::RepairDerived(repair) => {
      let mut page = existing.clone();
      if let Some(preview_text) = &repair.preview_text {
        let returned = conn
          .prepare_cached(REPAIR_PREVIEW_SQL)?
          .query_row(
            params![
              preview_text.as_str(),
              existing.id.as_str(),
              existing.version
            ],
            |_| Ok(()),
          )
          .optional()?;
        if returned.is_none() {
          return Err(disambiguate_missing_cas_row(
            conn,
            &existing.id,
            existing.version,
          ));
        }
        page.preview = preview_text.clone();
      }
      apply_search_index_action(conn, &existing.id, &repair.search_index)?;
      if let Some(links) = &repair.outgoing_links {
        replace_outgoing_links_core(conn, &existing.id, links)?;
      }
      Ok(page)
    }
    PageUpdatePlan::Mutate(mutation) => {
      let next_version = checked_next_version(existing.version)?;
      let updated_at = now_iso();
      let page_type_str = mutation.page_type.as_ref().map(PageType::as_str);
      let icon_str = mutation.icon.map(|opt| opt.as_ref().map(NoteIcon::as_str));
      let color_str = mutation
        .color
        .map(|opt| opt.as_ref().map(NoteColor::as_str));
      let is_template_int = mutation.is_template.map(i64::from);
      let is_snippet_int = mutation.is_snippet.map(i64::from);

      let mut sets: Vec<&'static str> = Vec::with_capacity(10);
      let mut values: Vec<&dyn ToSql> = Vec::with_capacity(12);
      macro_rules! push_col {
        ($opt:expr, $col:literal) => {
          if let Some(val) = $opt {
            sets.push($col);
            values.push(val);
          }
        };
      }
      push_col!(&mutation.title, "title = ?");
      push_col!(&mutation.content, "content = ?");
      push_col!(&page_type_str, "page_type = ?");
      push_col!(&mutation.preview_text, "preview_text = ?");
      push_col!(&icon_str, "icon = ?");
      push_col!(&color_str, "color = ?");
      push_col!(&is_template_int, "is_template = ?");
      push_col!(&is_snippet_int, "is_snippet = ?");

      sets.push("updated_at = ?");
      values.push(&updated_at);
      sets.push("version = ?");
      values.push(&next_version);
      values.push(&existing.id);
      values.push(&existing.version);

      let sql = format!(
        "UPDATE pages SET {} WHERE id = ? AND version = ? RETURNING updated_at, version",
        sets.join(", ")
      );
      // Dynamic SQL: the SET list is assembled from the changed fields, so
      // caching would only churn the 64-slot LRU of fixed hot statements.
      let returned: Option<(String, i64)> = conn
        .prepare(&sql)?
        .query_row(rusqlite::params_from_iter(values), |row| {
          Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .optional()?;
      let (returned_updated_at, returned_version) = match returned {
        Some(pair) => pair,
        None => {
          return Err(disambiguate_missing_cas_row(
            conn,
            &existing.id,
            existing.version,
          ))
        }
      };

      let mut updated = existing.clone();
      macro_rules! set_opt {
        ($src:expr, $dst:expr) => {
          if let Some(v) = $src {
            $dst = v;
          }
        };
      }
      set_opt!(mutation.title.map(str::to_string), updated.title);
      set_opt!(mutation.content.map(str::to_string), updated.content);
      set_opt!(mutation.page_type, updated.page_type);
      set_opt!(mutation.preview_text.clone(), updated.preview);
      set_opt!(mutation.icon, updated.icon);
      set_opt!(mutation.color, updated.color);
      set_opt!(mutation.is_template, updated.is_template);
      set_opt!(mutation.is_snippet, updated.is_snippet);
      updated.updated_at = returned_updated_at;
      updated.version = ensure_safe_js_int(returned_version, 1, "pages.version")?;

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
    SearchPlanStrategy::repo_direct(),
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
