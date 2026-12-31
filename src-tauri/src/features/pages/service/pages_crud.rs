use super::*;

/// Creates a page without owning a transaction. The caller must
/// already hold a write lock (`BEGIN IMMEDIATE`); the ingest core uses
/// this so the page, its attachment and its provenance commit as one
/// unit. `id` is supplied by the caller so provenance can be written
/// against it in the same transaction.
///
/// Create-from-template (ADR-037): the template wins over every
/// client-sent field. Its stored content is copied verbatim — never
/// re-resolved through starter-content rules — along with its type,
/// icon and colour. An unknown, trashed or non-template id fails
/// loudly here, before any row is written.
pub fn create_page_core(
  conn: &mut Connection,
  id: &str,
  input: &CreatePageInput,
) -> PageResult<Page> {
  let mut page_type = input.page_type;
  let content: String;
  let mut icon = input.icon;
  let mut color = input.color;
  if let Some(template_id) = &input.template_id {
    let template = repo::get_page_core(conn, template_id)?;
    match template {
      Some(t) if t.is_template => {
        page_type = t.page_type;
        content = t.content;
        icon = t.icon;
        color = t.color;
      }
      _ => return Err(page_validation("The selected template is not available.")),
    }
  } else {
    content = resolve_created_content(&input.page_type, &input.content)?;
  }

  let search_content = search_content_for_page_core(conn, &page_type, &content)?;

  if let Some(parent_id) = &input.parent_id {
    if repo::get_page_core(conn, parent_id)?.is_none() {
      return Err(PageError::Hierarchy {
        message: "Parent page not found".to_string(),
        status: 404,
      });
    }
  }
  let position = repo::next_child_position_core(conn, input.parent_id.as_deref())?;
  let page = repo::create_page_core(
    conn,
    &CreatePageCoreArgs {
      id: id.to_string(),
      title: input.title.clone(),
      page_type,
      content: content.clone(),
      search_content,
      parent_id: input.parent_id.clone(),
      position,
      icon,
      color,
      is_template: input.is_template.unwrap_or(false),
      is_snippet: input.is_snippet.unwrap_or(false),
    },
  )?;
  // Maintain the internal-link index for the new page (rich pages only).
  if page_type == PageType::Rich {
    repo::replace_outgoing_links_core(conn, id, &extract_page_links(&content))?;
  }
  Ok(page)
}

/// Transactional single-page create.
pub async fn create_page(worker: &DbWorker, input: &CreatePageInput) -> PageResult<Page> {
  input.validate()?;
  let id = Uuid::new_v4().to_string();
  let input = input.clone();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| create_page_core(c, &id, &input))
  })
  .await
}

/// Creates several related pages in ONE write transaction. Every item
/// goes through [`create_page_core`], so content validation, search
/// indexing and the internal-link index are identical to the
/// single-page path. A failure in any item rolls the whole batch back.
pub async fn create_pages_batch(
  worker: &DbWorker,
  inputs: &[CreatePageInput],
) -> PageResult<Vec<Page>> {
  for input in inputs {
    input.validate()?;
  }
  let inputs = inputs.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let mut pages = Vec::with_capacity(inputs.len());
      for input in &inputs {
        pages.push(create_page_core(c, &Uuid::new_v4().to_string(), input)?);
      }
      Ok(pages)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

/// Living page by id, or `None`.
pub async fn get_page(worker: &DbWorker, id: &str) -> PageResult<Option<Page>> {
  repo::get_page(worker, id).await
}

/// Living page by id, or [`PageError::NotFound`].
pub async fn get_page_or_throw(worker: &DbWorker, id: &str) -> PageResult<Page> {
  repo::get_page_or_throw(worker, id).await
}

/// Whether any page row (living or trashed) carries `id`. The
/// revision-history route probes this before listing, mirroring
/// Bun's raw `SELECT 1 FROM pages WHERE id = ?` (`pages.ts:598`).
pub async fn page_exists_including_trashed(worker: &DbWorker, id: &str) -> PageResult<bool> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    Ok(repo::get_page_including_trashed(conn, &id)?.is_some())
  })
  .await
}

// ---------------------------------------------------------------------------
// Update (optimistic concurrency, revision capture, link maintenance)
// ---------------------------------------------------------------------------

/// Executes a validated page update inside the caller's `BEGIN IMMEDIATE`
/// transaction against an already-loaded `existing` page whose version has
/// already been verified. Shared by [`update_page`] and diagram editing.
pub(super) fn apply_service_page_update_core(
  conn: &mut Connection,
  existing: Page,
  fields: &UpdatePageCoreFields,
  resolved_actor: RecoveryActor,
) -> PageResult<Page> {
  let content_unchanged = fields
    .content
    .as_deref()
    .is_none_or(|c| c == existing.content)
    && fields.page_type.is_none_or(|pt| pt == existing.page_type);
  let mut cached_existing_search: Option<String> = None;
  let plan = repo::plan_page_update_core(
    conn,
    &existing,
    fields,
    repo::SearchPlanStrategy::ServiceExtract(
      |c: &mut Connection, page_type: PageType, content: &str| {
        let extracted = search_content_for_page_core(c, &page_type, content)?;
        if content_unchanged {
          cached_existing_search = Some(extracted.clone());
        }
        Ok(extracted)
      },
    ),
    true,
  )?;

  match &plan {
    repo::PageUpdatePlan::Noop => Ok(existing),
    repo::PageUpdatePlan::RepairDerived(_) => {
      repo::execute_page_update_plan_core(conn, &existing, &plan)
    }
    repo::PageUpdatePlan::Mutate(mutation) => {
      let owned_existing_search;
      let existing_search: &str = if mutation.content.is_none() {
        if let repo::SearchIndexAction::Upsert { content, .. } = &mutation.search_index {
          content.as_ref()
        } else if let Some(cached) = cached_existing_search.as_deref() {
          cached
        } else {
          owned_existing_search =
            search_content_for_page_core(conn, &existing.page_type, &existing.content)?;
          &owned_existing_search
        }
      } else {
        owned_existing_search =
          search_content_for_page_core(conn, &existing.page_type, &existing.content)?;
        &owned_existing_search
      };
      let before_revision_id = capture_revision_core(
        conn,
        &existing,
        existing_search,
        RevisionCaptureKind::BeforeUpdate,
        resolved_actor,
        None,
        None,
      )?;
      let updated = repo::execute_page_update_plan_core(conn, &existing, &plan)?;
      log_operation_core(
        conn,
        OperationKind::PageUpdate,
        Some(&existing.id),
        Some(&before_revision_id),
        resolved_actor,
      )?;
      Ok(updated)
    }
  }
}

/// Updates page fields under the optimistic lock inside one `BEGIN IMMEDIATE`
/// transaction. Version validation runs before any no-op short-circuit, so
/// stale empty or identical requests return `VersionConflict` (`409`) with
/// zero writes; current empty or identical requests perform zero page
/// mutations (repairing stale in-scope derived state without incrementing
/// `version` or writing revisions/logs); actual mutations capture a
/// `before_update` revision, bump `version`, update derived stores, and log an
/// operation row atomically. A missing page returns `Ok(None)`.
pub async fn update_page(
  worker: &DbWorker,
  id: &str,
  input: &UpdatePageInput,
  actor: Option<RecoveryActor>,
) -> PageResult<Option<Page>> {
  input.validate()?;
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  let input = input.clone();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_core(c, &id)? else {
        return Ok(None);
      };
      if existing.version != input.version {
        return Err(PageError::VersionConflict {
          expected: input.version,
          actual: existing.version,
        });
      }
      if let Some(content) = &input.content {
        validate_replacement_content(&existing.page_type, content)?;
      }

      let fields = UpdatePageCoreFields {
        title: input.title,
        content: input.content,
        page_type: None,
        search_content: None,
        icon: input.icon,
        color: input.color,
        is_template: input.is_template,
        is_snippet: input.is_snippet,
        version: input.version,
      };
      let updated = apply_service_page_update_core(c, existing, &fields, resolved_actor)?;
      Ok(Some(updated))
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Conversion (closed pair list)
// ---------------------------------------------------------------------------
