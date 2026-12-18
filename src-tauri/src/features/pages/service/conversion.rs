use super::*;

/// The explicit, implemented conversion pairs, keyed `from->to`. A
/// closed list, not a matrix: `file->html`, `html->code`,
/// `code->markdown`, `code->render`.
pub fn can_convert_page(from: &PageType, to: &PageType) -> bool {
  matches!(
    (from, to),
    (PageType::File, PageType::Html)
      | (PageType::Html, PageType::Code)
      | (PageType::Code, PageType::Markdown)
      | (PageType::Code, PageType::Render)
  )
}

/// Escapes text placed into generated HTML markup. `&` first, exactly
/// as Bun's chained replaces.
pub(super) fn escape_html_text(value: &str) -> String {
  value
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&#39;")
}

pub(super) struct BuiltConversion {
  content: String,
  lossy: bool,
}

/// The living attachment's original name, for the file->html label
/// fallback (`getAttachment` with living visibility).
pub(super) fn living_attachment_original_name(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<Option<Option<String>>> {
  // Fixed SQL read on the file->html conversion path: keep it cached.
  let mut stmt = conn
    .prepare_cached("SELECT original_name FROM attachments WHERE id = ? AND deleted_at IS NULL")?;
  let row: Option<Option<String>> = stmt
    .query_row(params![attachment_id], |row| row.get(0))
    .optional()?;
  Ok(row)
}

/// Builds the target content for one explicit pair. Every branch parses
/// the source with its own canonical parser first, so malformed or
/// foreign stored content is refused before any write.
pub(super) fn build_converted_content(
  conn: &mut Connection,
  from: &PageType,
  to: &PageType,
  stored_content: &str,
) -> PageResult<BuiltConversion> {
  if *from == PageType::File && *to == PageType::Html {
    let parsed = parse_file_content(stored_content)
      .map_err(|e| page_validation(format!("Source Document is invalid: {e}")))?;
    let Some(attachment_id) = attachment_id_from_url(&parsed.attachment_url) else {
      return Err(page_validation(
        "This Document does not reference a valid attachment.",
      ));
    };
    // The referenced file must still exist as a living attachment. It
    // is never deleted or rewritten, so the original bytes stay
    // available through the new page's link.
    let Some(original_name) = living_attachment_original_name(conn, &attachment_id)? else {
      return Err(page_validation(
        "The file for this Document is no longer available.",
      ));
    };
    let label = escape_html_text(
      &parsed
        .display_name
        .clone()
        .or(original_name)
        .unwrap_or_else(|| "Attached file".to_string()),
    );
    let href = escape_html_text(&format!("{}/view", parsed.attachment_url));
    let html = format!(
      "<p>Converted from the Document <strong>{label}</strong>. <a href=\"{href}\">Open the original file</a>.</p>"
    );
    return Ok(BuiltConversion {
      // Outside-derived content never starts enabled (ADR-048), even
      // though new in-app-authored pages default to jsEnabled: true.
      content: serialize_html_content(&HtmlContent {
        html,
        js_enabled: false,
      }),
      lossy: true,
    });
  }
  if *from == PageType::Html && *to == PageType::Code {
    let parsed = parse_html_content(stored_content)
      .map_err(|e| page_validation(format!("Source HTML page is invalid: {e}")))?;
    return Ok(BuiltConversion {
      content: serialize_code_content(&CodeContent {
        language: "html".to_string(),
        source: parsed.html,
      }),
      lossy: true,
    });
  }
  if *from == PageType::Code && *to == PageType::Markdown {
    let parsed = parse_code_content(stored_content)
      .map_err(|e| page_validation(format!("Source Code Note is invalid: {e}")))?;
    let lossy = parsed.language != "markdown";
    return Ok(BuiltConversion {
      content: serialize_markdown_content(&parsed.source),
      lossy,
    });
  }
  if *from == PageType::Code && *to == PageType::Render {
    let parsed = parse_code_content(stored_content)
      .map_err(|e| page_validation(format!("Source Code Note is invalid: {e}")))?;
    // The source text moves into the Render Note itself. No companion
    // page is created, so the conversion yields exactly one tree row.
    return Ok(BuiltConversion {
      content: serialize_render_content(&RenderContent {
        source: parsed.source,
        mode: "component".to_string(),
        enabled: false,
        language: "jsx".to_string(),
      }),
      lossy: false,
    });
  }
  Err(page_validation(format!(
    "Conversion from {} to {} is not available.",
    from.as_str(),
    to.as_str()
  )))
}

/// Validates freshly built target content against the target type's own
/// schema.
pub(super) fn validate_converted_content(to: &PageType, content: &str) -> PageResult<()> {
  match to {
    PageType::Html => parse_html_content(content)
      .map_err(|e| page_validation(format!("Converted HTML page is invalid: {e}")))
      .map(|_| ()),
    PageType::Code => parse_code_content(content)
      .map_err(|e| page_validation(format!("Converted Code Note is invalid: {e}")))
      .map(|_| ()),
    PageType::Markdown => parse_markdown_page_content(content)
      .map_err(|e| page_validation(format!("Converted Markdown note is invalid: {e}")))
      .map(|_| ()),
    PageType::Render => parse_render_content(content)
      .map_err(|e| page_validation(format!("Converted Render Note is invalid: {e}")))
      .map(|_| ()),
    other => Err(page_validation(format!(
      "Conversion to {} is not available.",
      other.as_str()
    ))),
  }
}

/// The from/to/lossy triple of a committed conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionInfo {
  pub from: PageType,
  pub to: PageType,
  pub lossy: bool,
}

/// Result of a committed conversion. `warning` is present only when
/// lossy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertPageResult {
  pub page: Page,
  pub warning: Option<String>,
  pub conversion: ConversionInfo,
}

/// Version-checked, single-transaction type conversion. The read,
/// expected-version check, source parse, target build, target
/// validation, before-revision capture, guarded write, search
/// re-index and operation log all share one `BEGIN IMMEDIATE`. The
/// before-revision is the preservation mechanism for lossy pairs.
pub async fn convert_page(
  worker: &DbWorker,
  id: &str,
  input: &ConvertPageInput,
) -> PageResult<Option<ConvertPageResult>> {
  input.validate()?;
  let id = id.to_string();
  let input = input.clone();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_core(c, &id)? else {
        return Ok(None);
      };
      if existing.version != input.expected_version {
        return Err(PageError::VersionConflict {
          expected: input.expected_version,
          actual: existing.version,
        });
      }
      if !can_convert_page(&existing.page_type, &input.target_type) {
        return Err(page_validation(format!(
          "Conversion from {} to {} is not available.",
          existing.page_type.as_str(),
          input.target_type.as_str()
        )));
      }
      let built = build_converted_content(
        c,
        &existing.page_type,
        &input.target_type,
        &existing.content,
      )?;
      validate_converted_content(&input.target_type, &built.content)?;
      let search_content = search_content_for_page_core(c, &input.target_type, &built.content)?;
      let existing_search =
        search_content_for_page_core(c, &existing.page_type, &existing.content)?;
      let before_revision_id = capture_revision_core(
        c,
        &existing,
        &existing_search,
        RevisionCaptureKind::BeforeUpdate,
        RecoveryActor::LocalClient,
        None,
        None,
      )?;
      let updated = repo::update_page_core(
        c,
        &id,
        &UpdatePageCoreFields {
          page_type: Some(input.target_type),
          content: Some(built.content.clone()),
          search_content: Some(search_content),
          version: input.expected_version,
          ..Default::default()
        },
      )?;
      let Some(updated) = updated else {
        // Bun commits the captured revision and returns null here; the
        // branch is unreachable on the serialized connection (the page
        // and its version were just checked), preserved for shape.
        return Ok(None);
      };
      log_operation_core(
        c,
        OperationKind::PageUpdate,
        Some(&id),
        Some(&before_revision_id),
        RecoveryActor::LocalClient,
      )?;
      Ok(Some(ConvertPageResult {
        warning: if built.lossy {
          Some(CONVERSION_LOSSY_WARNING.to_string())
        } else {
          None
        },
        conversion: ConversionInfo {
          from: existing.page_type,
          to: input.target_type,
          lossy: built.lossy,
        },
        page: updated,
      }))
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Duplicate
// ---------------------------------------------------------------------------
