//! Page service: business rules over the repository cores (Phase 3
//! tasks 3, 4, 5-service-part, 7-service-part, 8, 9-service-part, 10,
//! 11).
//!
//! Faithful port of `src/server/services/page-service.ts`. The split of
//! responsibilities is Bun's, preserved exactly:
//!
//! - **Repository** (`repo.rs`, Round A): storage mechanics — rows, CAS
//!   updates, sibling reindexing, search-row upserts, link rows,
//!   hierarchy walks, snapshot reads/writes.
//! - **Service** (this module): everything that needs a *decision*
//!   before SQL — content validation per type, searchable-text
//!   composition (`search_content_for_page` = extraction + attachment
//!   composition), revision capture and operation logging
//!   (`capture_revision_core` / `log_operation_core`), actor
//!   resolution, template resolution, batch normalisation/ordering,
//!   conversion pairs, and the backlink-snippet/backlink-count merges.
//!
//! Bun functions take a synchronous `Database`; the Rust split mirrors
//! Round A: `*_core` functions take `&mut Connection` and run inside
//! the caller's transaction on the DB worker thread, and the public
//! async wrappers submit one closure that runs `BEGIN IMMEDIATE` …
//! `COMMIT`/`ROLLBACK` with identical boundaries. Where Bun has no
//! transaction (reads, `duplicatePage`'s pre-read,
//! `reindexPagesReferencingAttachment`), none is opened here either.
//!
//! Recovery service logic lives here, not in a separate
//! `features/recovery/` slice: Bun keeps it in `page-service.ts`
//! (`restorePage`, `restorePages`, `pruneRecoveryData`,
//! `listPageRevisions`, `listRecoveryOperations`,
//! `latestPreDeleteRevisionId`, `permanentlyDeletePage`), and the
//! revision/operation storage cores already live in `pages/repo.rs`.
//! Splitting it out would create a second home for one capability;
//! Phase 4's recovery routes can still mount from this module.
//!
//! Errors are the typed [`PageError`] variants (Round A models plus
//! `PageValidation` / `RecoveryDataExpired` / `DiagramNotFound` /
//! `DiagramMalformed`); `rusqlite` internals never surface. No HTTP
//! types: Phase 4 maps variants to status and JSON.

use super::diagrams::{
  create_starter_visual_content, parse_rich_content, parse_visual_page_content,
  update_diagram_source as update_diagram_source_content, VisualPageDiagramLanguage,
};
use super::models::{
  extract_page_links, find_link_context, js_trim, utf16_len, BatchMovePageInput, ChildSnapshot,
  ConvertPageInput, CreatePageInput, ListPagesOptions, MovePageResult, OperationKind,
  OperationRecord, OperationStatus, Page, PageError, PageListResult, PageResult, PageType,
  PruneResult, RecoveryActor, RevisionCaptureKind, RevisionSnapshot, UpdatePageInput,
  MAX_PAGE_REVISIONS_PER_PAGE, MAX_TEXT_SOURCE_CHARS, RECOVERY_RETENTION_DAYS,
};
use super::repo::{
  self, CreatePageCoreArgs, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
  UpdatePageCoreFields,
};
use super::search::{compose_searchable_content, extract_searchable_content};
use crate::core::db::DbWorker;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Milliseconds per day (`MS_PER_DAY` in Bun's service).
const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// The single warning text for a lossy conversion
/// (`CONVERSION_LOSSY_WARNING`).
pub const CONVERSION_LOSSY_WARNING: &str = "This conversion keeps the original as a revision you can restore. Some formatting or file data is not carried into the new type.";

/// Largest HTML document in UTF-8 bytes (`MAX_HTML_BYTES`).
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;

/// Resolves the recovery actor: omitted means the local client. Bun
/// validates the string against the closed set and throws
/// `PageValidationError('Invalid recovery actor')`; the Rust type makes
/// an invalid actor unrepresentable, so resolution cannot fail here.
fn resolve_actor(actor: Option<RecoveryActor>) -> RecoveryActor {
  actor.unwrap_or(RecoveryActor::LocalClient)
}

/// Whether a captured revision has aged out of the retention window:
/// `Date.parse(capturedAt) < Date.now() - RECOVERY_RETENTION_DAYS days`.
/// An unparseable timestamp is `NaN` in JS, and `NaN < x` is false, so
/// it reads as not expired — preserved.
fn is_expired(captured_at: &str) -> bool {
  let Ok(captured) = chrono::DateTime::parse_from_rfc3339(captured_at) else {
    return false;
  };
  let cutoff_ms = chrono::Utc::now().timestamp_millis() - RECOVERY_RETENTION_DAYS * MS_PER_DAY;
  captured.timestamp_millis() < cutoff_ms
}

fn page_validation(message: impl Into<String>) -> PageError {
  PageError::PageValidation(message.into())
}

// ---------------------------------------------------------------------------
// Attachment references (Bun `attachment-references.ts`, service part)
// ---------------------------------------------------------------------------

/// Every attachment id referenced by stored content, de-duplicated in
/// first-appearance order. The id shape is matched loosely — an id
/// anywhere in the content is a reference, however it was written
/// (`/\/api\/attachments\/([A-Za-z0-9_-]{1,64})/g`).
pub fn attachment_ids_in_content(content: &str) -> Vec<String> {
  const PREFIX: &str = "/api/attachments/";
  let bytes = content.as_bytes();
  let mut seen: HashSet<String> = HashSet::new();
  let mut ordered: Vec<String> = Vec::new();
  let mut from = 0usize;
  while from < bytes.len() {
    let Some(rel) = content[from..].find(PREFIX) else {
      break;
    };
    let start = from + rel + PREFIX.len();
    let mut end = start;
    while end < bytes.len()
      && end - start < 64
      && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
    {
      end += 1;
    }
    if end > start {
      let id = &content[start..end];
      if seen.insert(id.to_string()) {
        ordered.push(id.to_string());
      }
      from = end;
    } else {
      // No id at this prefix: the regex engine advances one character
      // and retries, so the next prefix occurrence is the next chance.
      from = from + rel + 1;
    }
  }
  ordered
}

/// The extracted text of the **living** attachments a page references,
/// in the page's own order. Dangling references and empty texts are
/// skipped; a soft-deleted attachment's text stops being findable the
/// moment it enters the trash. Chunked at 500 bound variables, as Bun.
fn attachment_text_for_content_core(
  conn: &mut Connection,
  content: &str,
) -> PageResult<Vec<String>> {
  let ids = attachment_ids_in_content(content);
  if ids.is_empty() {
    return Ok(Vec::new());
  }
  let mut by_id: HashMap<String, String> = HashMap::new();
  for chunk in ids.chunks(500) {
    let placeholders = vec!["?"; chunk.len()].join(", ");
    let sql = format!(
      "SELECT id, extracted_text FROM attachments
       WHERE id IN ({placeholders}) AND deleted_at IS NULL
         AND extracted_text IS NOT NULL AND extracted_text <> ''"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
      Ok((
        row.get::<_, String>(0)?,
        row.get::<_, Option<String>>(1)?,
      ))
    })?;
    for row in mapped {
      let (id, text) = row?;
      by_id.insert(id, text.unwrap_or_default());
    }
  }
  let mut out = Vec::new();
  for id in &ids {
    if let Some(text) = by_id.get(id) {
      if !text.is_empty() {
        out.push(text.clone());
      }
    }
  }
  Ok(out)
}

/// The ids of every page whose content references the given attachment
/// (LIKE prefilter, then regex confirmation — the same two-step Bun
/// uses because a parameter cannot be interpolated into the pattern).
/// Includes trashed pages, exactly as Bun's query does.
pub(crate) fn page_ids_referencing_attachment_core(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<Vec<String>> {
  let mut stmt = conn.prepare(
    "SELECT id, content FROM pages
     WHERE content LIKE '%' || ? || '%'
       AND content LIKE '%/api/attachments/%'",
  )?;
  let mapped = stmt.query_map(params![attachment_id], |row| {
    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
  })?;
  let mut confirmed = Vec::new();
  for row in mapped {
    let (id, content) = row?;
    if attachment_ids_in_content(&content).iter().any(|found| found == attachment_id) {
      confirmed.push(id);
    }
  }
  Ok(confirmed)
}

/// A page's complete searchable representation: its own text plus the
/// extracted text of every document it references. **The one place a
/// search row is computed** — every create, update, duplicate and
/// reindex goes through here. Caller owns the transaction (the
/// attachment lookup reads on the same connection).
pub fn search_content_for_page_core(
  conn: &mut Connection,
  page_type: &PageType,
  stored_content: &str,
) -> PageResult<String> {
  let own = extract_searchable_content(page_type, stored_content);
  let attachment_texts = attachment_text_for_content_core(conn, stored_content)?;
  Ok(compose_searchable_content(&own, &attachment_texts))
}

/// Recomputes the search rows of pages whose text may have changed
/// because an attachment was removed from underneath them. Bun opens
/// no transaction here (bare statements); preserved. Returns the
/// number of pages referencing the attachment (including trashed ones,
/// which are counted but not reindexed — Bun parity).
pub fn reindex_pages_referencing_attachment_core(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<usize> {
  let page_ids = page_ids_referencing_attachment_core(conn, attachment_id)?;
  for page_id in &page_ids {
    let Some(page) = repo::get_page_core(conn, page_id)? else {
      continue;
    };
    let search_content = search_content_for_page_core(conn, &page.page_type, &page.content)?;
    repo::reindex_page_search_core(conn, page_id, &search_content)?;
  }
  Ok(page_ids.len())
}

/// Recomputes search rows for pages referencing an attachment (see core).
pub async fn reindex_pages_referencing_attachment(
  worker: &DbWorker,
  attachment_id: &str,
) -> PageResult<usize> {
  let attachment_id = attachment_id.to_string();
  repo::run(worker, move |conn| {
    reindex_pages_referencing_attachment_core(conn, &attachment_id)
  })
  .await
}

// ---------------------------------------------------------------------------
// Revision capture and operation logging (Bun `*Core` functions)
// ---------------------------------------------------------------------------

/// Captures a pre-mutation snapshot inside the caller's transaction.
/// The searchable text is always recomputed through the one shared
/// extractor by the caller, never copied from raw page JSON. Returns
/// the new revision id. (Bun validates the capture-kind string; the
/// Rust enum makes an invalid kind unrepresentable.)
pub fn capture_revision_core(
  conn: &mut Connection,
  page: &Page,
  search_content: &str,
  capture_kind: RevisionCaptureKind,
  actor: RecoveryActor,
  children_snapshot: Option<&str>,
  links_snapshot: Option<&str>,
) -> PageResult<String> {
  let id = Uuid::new_v4().to_string();
  repo::insert_revision_core(
    conn,
    &RevisionSnapshot {
      id: id.clone(),
      page_id: page.id.clone(),
      version: page.version,
      title: page.title.clone(),
      content: page.content.clone(),
      page_type: page.page_type,
      parent_id: page.parent_id.clone(),
      position: page.position,
      search_content: Some(search_content.to_string()),
      children_snapshot: children_snapshot.map(str::to_string),
      links_snapshot: links_snapshot.map(str::to_string),
      capture_kind,
      actor: Some(actor),
      captured_at: repo::now_iso(),
      created_at: page.created_at.clone(),
      icon: page.icon,
      color: page.color,
      is_template: page.is_template,
      is_snippet: page.is_snippet,
    },
  )?;
  Ok(id)
}

/// Records one committed recovery operation. The chain rule is enforced
/// here: the newest still-open operation for the page gets this
/// operation's `before_revision_id` as its `after_revision_id`, so one
/// revision can be referenced by two operations and the retention
/// prune must check both. Returns the new operation id.
pub fn log_operation_core(
  conn: &mut Connection,
  kind: OperationKind,
  target_page_id: Option<&str>,
  before_revision_id: Option<&str>,
  actor: RecoveryActor,
) -> PageResult<String> {
  if before_revision_id.is_some() && target_page_id.is_some() {
    conn.execute(
      "UPDATE operation_log SET after_revision_id = ?
       WHERE id = (
         SELECT id FROM operation_log
         WHERE target_page_id = ? AND after_revision_id IS NULL
         ORDER BY created_at DESC, rowid DESC LIMIT 1
       )",
      params![before_revision_id, target_page_id],
    )?;
  }
  let id = Uuid::new_v4().to_string();
  repo::insert_operation_core(
    conn,
    &OperationRecord {
      id: id.clone(),
      operation_kind: kind,
      target_page_id: target_page_id.map(str::to_string),
      target_attachment_id: None,
      before_revision_id: before_revision_id.map(str::to_string),
      after_revision_id: None,
      actor: Some(actor),
      status: OperationStatus::Committed,
      created_at: repo::now_iso(),
    },
  )?;
  Ok(id)
}

// ---------------------------------------------------------------------------
// Canonical content validation (shared schemas, service write paths)
// ---------------------------------------------------------------------------

/// Zod's `received` type name for a JSON value (or `undefined` when the
/// key is absent), for the `Invalid input: expected X, received Y`
/// messages Bun's parsers surface verbatim.
fn zod_received(value: Option<&Value>) -> &'static str {
  match value {
    None => "undefined",
    Some(Value::Null) => "null",
    Some(Value::Bool(_)) => "boolean",
    Some(Value::Number(_)) => "number",
    Some(Value::String(_)) => "string",
    Some(Value::Array(_)) => "array",
    Some(Value::Object(_)) => "object",
  }
}

fn expected_string(value: Option<&Value>) -> Result<String, String> {
  match value.and_then(Value::as_str) {
    Some(s) => Ok(s.to_string()),
    None => Err(format!(
      "Invalid input: expected string, received {}",
      zod_received(value)
    )),
  }
}

fn expected_bool(value: Option<&Value>) -> Result<bool, String> {
  match value.and_then(Value::as_bool) {
    Some(b) => Ok(b),
    None => Err(format!(
      "Invalid input: expected boolean, received {}",
      zod_received(value)
    )),
  }
}

/// `z.strictObject` unknown-key rejection: the first unrecognized key
/// in document order, with Zod's exact message.
fn reject_unknown_keys(
  obj: &serde_json::Map<String, Value>,
  allowed: &[&str],
) -> Result<(), String> {
  for key in obj.keys() {
    if !allowed.contains(&key.as_str()) {
      return Err(format!("Unrecognized key: \"{key}\""));
    }
  }
  Ok(())
}

fn expected_object<'a>(
  value: &'a Value,
) -> Result<&'a serde_json::Map<String, Value>, String> {
  value.as_object().ok_or_else(|| {
    format!(
      "Invalid input: expected object, received {}",
      zod_received(Some(value))
    )
  })
}

fn expected_literal(value: Option<&Value>, literal: i64) -> Result<(), String> {
  match value {
    Some(v) if super::diagrams::json_number_eq(v, literal) => Ok(()),
    _ => Err(format!("Invalid input: expected {literal}")),
  }
}

/// Parsed canonical HTML-page content (`HtmlPageContentV3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlContent {
  pub html: String,
  pub js_enabled: bool,
}

/// Parses and validates HTML-page content against the canonical v3
/// schema. Error strings are Bun's verbatim (JSON failure, Zod first
/// issue, byte-bound refine).
pub fn parse_html_content(raw: &str) -> Result<HtmlContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("HTML page content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(obj, &["version", "html", "jsEnabled"])?;
    expected_literal(obj.get("version"), 3)?;
    let html = expected_string(obj.get("html"))?;
    if html.len() > MAX_HTML_BYTES {
      return Err(format!(
        "html exceeds the maximum of {MAX_HTML_BYTES} UTF-8 bytes"
      ));
    }
    let js_enabled = expected_bool(obj.get("jsEnabled"))?;
    Ok(HtmlContent { html, js_enabled })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// The canonical empty HTML document (`EMPTY_HTML_DOCUMENT`).
const EMPTY_HTML_DOCUMENT: &str = "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title></title>\n</head>\n<body>\n\n</body>\n</html>\n";

/// A fresh, empty HTML page: canonical empty document, scripts enabled
/// (own-code trust, ADR-048 — new pages only; stored values are never
/// rewritten).
pub fn create_empty_html_content() -> HtmlContent {
  HtmlContent {
    html: EMPTY_HTML_DOCUMENT.to_string(),
    js_enabled: true,
  }
}

/// Serializes HTML-page content for storage.
pub fn serialize_html_content(content: &HtmlContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(3.into()));
  map.insert("html".to_string(), Value::String(content.html.clone()));
  map.insert(
    "jsEnabled".to_string(),
    Value::Bool(content.js_enabled),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Parsed canonical Code Note content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeContent {
  pub language: String,
  pub source: String,
}

/// Parses and validates Code Note content. Error strings are Bun's
/// verbatim.
pub fn parse_code_content(raw: &str) -> Result<CodeContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Code Note content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(obj, &["version", "language", "source"])?;
    expected_literal(obj.get("version"), 1)?;
    Ok(CodeContent {
      language: expected_string(obj.get("language"))?,
      source: expected_string(obj.get("source"))?,
    })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// A fresh, empty Code Note (`plaintext`, empty source).
pub fn create_empty_code_content() -> CodeContent {
  CodeContent {
    language: "plaintext".to_string(),
    source: String::new(),
  }
}

/// Serializes a Code Note for storage; the source is written verbatim.
pub fn serialize_code_content(content: &CodeContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(1.into()));
  map.insert(
    "language".to_string(),
    Value::String(content.language.clone()),
  );
  map.insert("source".to_string(), Value::String(content.source.clone()));
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Parsed canonical File Note content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
  pub attachment_url: String,
  pub display_name: Option<String>,
  pub detected_format: String,
}

/// Extracts the opaque id from a canonical attachment URL
/// (`^/api/attachments/([A-Za-z0-9_-]{1,64})$`), or `None`.
pub fn attachment_id_from_url(url: &str) -> Option<String> {
  let id = url.strip_prefix("/api/attachments/")?;
  if id.is_empty()
    || id.len() > 64
    || !id
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
  {
    return None;
  }
  Some(id.to_string())
}

/// Parses and validates File Note content. Error strings are Bun's
/// verbatim, including the custom URL-pattern message.
pub fn parse_file_content(raw: &str) -> Result<FileContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Document content must be canonical JSON.".to_string());
  };
  let result = (|| {
    let obj = expected_object(&parsed)?;
    reject_unknown_keys(
      obj,
      &["version", "attachmentUrl", "displayName", "detectedFormat"],
    )?;
    expected_literal(obj.get("version"), 1)?;
    let attachment_url = expected_string(obj.get("attachmentUrl"))?;
    if attachment_id_from_url(&attachment_url).is_none() {
      return Err("A Document must reference one canonical attachment URL.".to_string());
    }
    let display_name = match obj.get("displayName") {
      None => None,
      Some(v) => Some(expected_string(Some(v))?),
    };
    let detected_format = expected_string(obj.get("detectedFormat"))?;
    if detected_format.is_empty() {
      return Err("Too small: expected string to have >=1 characters".to_string());
    }
    Ok(FileContent {
      attachment_url,
      display_name,
      detected_format,
    })
  })();
  super::models::release_stored_json(parsed);
  result
}

/// Parsed canonical Render Note content (always the v2 shape; v1
/// documents upgrade `language` to `jsx` in memory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderContent {
  pub source: String,
  pub mode: String,
  pub enabled: bool,
  pub language: String,
}

/// Parses and validates Render Note content. Any schema failure is
/// Bun's union failure message, `Invalid input`; only the JSON failure
/// has its own string.
pub fn parse_render_content(raw: &str) -> Result<RenderContent, String> {
  let Some(parsed) = super::models::parse_stored_json(raw) else {
    return Err("Render Note content must be canonical JSON.".to_string());
  };
  let result = parse_render_value(&parsed);
  super::models::release_stored_json(parsed);
  result
}

fn parse_render_value(parsed: &Value) -> Result<RenderContent, String> {
  let invalid = || "Invalid input".to_string();
  let Some(obj) = parsed.as_object() else {
    return Err(invalid());
  };
  let version = obj.get("version");
  let is_v1 = version.map(|v| super::diagrams::json_number_eq(v, 1)).unwrap_or(false);
  let is_v2 = version.map(|v| super::diagrams::json_number_eq(v, 2)).unwrap_or(false);
  if !is_v1 && !is_v2 {
    return Err(invalid());
  }
  let allowed: &[&str] = if is_v1 {
    &["version", "source", "mode", "enabled"]
  } else {
    &["version", "source", "mode", "enabled", "language"]
  };
  if reject_unknown_keys(obj, allowed).is_err() {
    return Err(invalid());
  }
  let source = expected_string(obj.get("source")).map_err(|_| invalid())?;
  let mode = expected_string(obj.get("mode")).map_err(|_| invalid())?;
  if mode != "component" && mode != "script" {
    return Err(invalid());
  }
  let enabled = expected_bool(obj.get("enabled")).map_err(|_| invalid())?;
  let language = if is_v1 {
    "jsx".to_string()
  } else {
    let language = expected_string(obj.get("language")).map_err(|_| invalid())?;
    if language != "jsx" && language != "tsx" {
      return Err(invalid());
    }
    language
  };
  Ok(RenderContent {
    source,
    mode,
    enabled,
    language,
  })
}

/// A fresh, enabled Render Note with empty source, in JSX mode.
pub fn create_empty_render_content() -> RenderContent {
  RenderContent {
    source: String::new(),
    mode: "component".to_string(),
    enabled: true,
    language: "jsx".to_string(),
  }
}

/// Serializes a Render Note for storage (always the current v2 shape).
pub fn serialize_render_content(content: &RenderContent) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(2.into()));
  map.insert("source".to_string(), Value::String(content.source.clone()));
  map.insert("mode".to_string(), Value::String(content.mode.clone()));
  map.insert("enabled".to_string(), Value::Bool(content.enabled));
  map.insert(
    "language".to_string(),
    Value::String(content.language.clone()),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// The Markdown starter source (`MARKDOWN_STARTER_SOURCE`).
pub const MARKDOWN_STARTER_SOURCE: &str = "# Topic Title\n\n> A one-line summary of what this note covers.\n\n## Key Points\n\n- First important point\n- Second important point\n- Third important point\n\n## Definitions\n\n| Term      | Meaning        |\n| --------- | -------------- |\n| Concept A | Short meaning |\n| Concept B | Short meaning |\n\n## Code\n\n```ts\nconst example = 'replace with real code';\n```\n\n## Checklist\n\n- [ ] Read the source material\n- [ ] Summarize in your own words\n- [ ] Test your understanding\n\nSee the [project home](https://example.com) for related notes.\n";

/// Serializes Markdown page content for storage.
pub fn serialize_markdown_content(markdown: &str) -> String {
  let mut map = serde_json::Map::new();
  map.insert("version".to_string(), Value::Number(1.into()));
  map.insert(
    "markdown".to_string(),
    Value::String(markdown.to_string()),
  );
  serde_json::to_string(&Value::Object(map)).unwrap_or_default()
}

/// Starter content used when a Markdown page is created.
pub fn create_starter_markdown_content() -> String {
  serialize_markdown_content(MARKDOWN_STARTER_SOURCE)
}

/// Parses Markdown page content, returning the source on success. The
/// two failures are reported separately, exactly as Bun: over-length
/// names the limit, a wrong version names the version mismatch, and
/// everything else is the generic invalid-document message. Issue
/// order is field order (version before markdown), as in Zod.
pub fn parse_markdown_page_content(stored: &str) -> Result<String, String> {
  let trimmed = js_trim(stored);
  if trimmed.is_empty() {
    return Err("Stored content is empty.".to_string());
  }
  let Some(parsed) = super::models::parse_stored_json(trimmed) else {
    return Err("Stored content is not valid JSON.".to_string());
  };
  let result = (|| {
    let generic = || "Stored content is not a valid Markdown page document.".to_string();
    let Some(obj) = parsed.as_object() else {
      return Err(generic());
    };
    let version_ok = obj
      .get("version")
      .map(|v| super::diagrams::json_number_eq(v, 1))
      .unwrap_or(false);
    if !version_ok {
      return Err("This note was saved by a different version of RTWiki.".to_string());
    }
    let Some(markdown) = obj.get("markdown").and_then(Value::as_str) else {
      return Err(generic());
    };
    if utf16_len(markdown) > MAX_TEXT_SOURCE_CHARS {
      return Err(format!(
        "This note's Markdown is longer than the {} character limit.",
        "100,000"
      ));
    }
    Ok(markdown.to_string())
  })();
  super::models::release_stored_json(parsed);
  result
}

/// Resolves the stored content string for a newly created page.
/// Lenient creation: an omitted/empty content string becomes the
/// canonical starter document for html/diagram/markdown/code/render;
/// rich and file store `''` verbatim ("not uploaded yet" / editor
/// supplies the document on load). Any other value must already be
/// canonical and is stored verbatim, never re-serialized.
fn resolve_created_content(page_type: &PageType, content: &str) -> PageResult<String> {
  match page_type {
    PageType::Html => {
      if content.is_empty() {
        return Ok(serialize_html_content(&create_empty_html_content()));
      }
      parse_html_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Diagram => {
      if content.is_empty() {
        return Ok(create_starter_visual_content());
      }
      parse_visual_page_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Markdown => {
      if content.is_empty() {
        return Ok(create_starter_markdown_content());
      }
      parse_markdown_page_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Rich => {
      if content.is_empty() {
        return Ok(content.to_string());
      }
      parse_rich_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::File => {
      if content.is_empty() {
        return Ok(content.to_string());
      }
      parse_file_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Code => {
      if content.is_empty() {
        return Ok(serialize_code_content(&create_empty_code_content()));
      }
      parse_code_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
    PageType::Render => {
      if content.is_empty() {
        return Ok(serialize_render_content(&create_empty_render_content()));
      }
      parse_render_content(content).map_err(page_validation)?;
      Ok(content.to_string())
    }
  }
}

/// Validates replacement content against the page's own (immutable)
/// type. Empty content is **not** special-cased here: on update it
/// means "the caller sent nothing useful", and quietly replacing a
/// note with a template because a write arrived empty is data loss.
fn validate_replacement_content(page_type: &PageType, content: &str) -> PageResult<()> {
  match page_type {
    PageType::Html => parse_html_content(content).map_err(page_validation).map(|_| ()),
    PageType::Diagram => parse_visual_page_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Markdown => parse_markdown_page_content(content)
      .map_err(page_validation)
      .map(|_| ()),
    PageType::Rich => {
      if content.is_empty() {
        return Err(page_validation("Rich Note content cannot be empty."));
      }
      parse_rich_content(content).map_err(page_validation)
    }
    PageType::File => parse_file_content(content).map_err(page_validation).map(|_| ()),
    PageType::Code => parse_code_content(content).map_err(page_validation).map(|_| ()),
    PageType::Render => parse_render_content(content).map_err(page_validation).map(|_| ()),
  }
}

/// True when the page type owns a dedicated Mermaid workspace
/// (`VISUAL_PAGE_TYPES` — Diagram only).
pub fn is_visual_page_type(page_type: &PageType) -> bool {
  *page_type == PageType::Diagram
}

// ---------------------------------------------------------------------------
// Create (single, batch, template resolution)
// ---------------------------------------------------------------------------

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

/// Updates title and/or content under the optimistic lock. The read,
/// validation, revision capture, CAS write, search update, link
/// replacement and operation row all share one write lock: a stale
/// version rolls the whole unit back, so no revision or log row
/// survives a 409. A no-field write is a no-op (no revision, no log
/// row); a missing page returns `None`.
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
      if input.is_noop() {
        return Ok(Some(existing));
      }
      let search_content = match &input.content {
        Some(content) => {
          validate_replacement_content(&existing.page_type, content)?;
          search_content_for_page_core(c, &existing.page_type, content)?
        }
        None => search_content_for_page_core(c, &existing.page_type, &existing.content)?,
      };
      let existing_search =
        search_content_for_page_core(c, &existing.page_type, &existing.content)?;
      let before_revision_id = capture_revision_core(
        c,
        &existing,
        &existing_search,
        RevisionCaptureKind::BeforeUpdate,
        resolved_actor,
        None,
        None,
      )?;
      let updated = repo::update_page_core(
        c,
        &id,
        &UpdatePageCoreFields {
          title: input.title.clone(),
          content: input.content.clone(),
          page_type: None,
          search_content: Some(search_content),
          icon: input.icon,
          color: input.color,
          is_template: input.is_template,
          is_snippet: input.is_snippet,
          version: input.version,
        },
      )?;
      // Maintain the internal-link index on every content write.
      // Non-rich page types cannot carry wiki links, so their outgoing
      // set is cleared.
      if updated.is_some() {
        if let Some(content) = &input.content {
          let links = if existing.page_type == PageType::Rich {
            extract_page_links(content)
          } else {
            Vec::new()
          };
          repo::replace_outgoing_links_core(c, &id, &links)?;
        }
      }
      log_operation_core(
        c,
        OperationKind::PageUpdate,
        Some(&id),
        Some(&before_revision_id),
        resolved_actor,
      )?;
      Ok(updated)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Conversion (closed pair list)
// ---------------------------------------------------------------------------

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
fn escape_html_text(value: &str) -> String {
  value
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&#39;")
}

struct BuiltConversion {
  content: String,
  lossy: bool,
}

/// The living attachment's original name, for the file->html label
/// fallback (`getAttachment` with living visibility).
fn living_attachment_original_name(
  conn: &mut Connection,
  attachment_id: &str,
) -> PageResult<Option<Option<String>>> {
  let row: Option<Option<String>> = conn
    .query_row(
      "SELECT original_name FROM attachments WHERE id = ? AND deleted_at IS NULL",
      params![attachment_id],
      |row| row.get(0),
    )
    .optional()?;
  Ok(row)
}

/// Builds the target content for one explicit pair. Every branch parses
/// the source with its own canonical parser first, so malformed or
/// foreign stored content is refused before any write.
fn build_converted_content(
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
fn validate_converted_content(to: &PageType, content: &str) -> PageResult<()> {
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
      let search_content =
        search_content_for_page_core(c, &input.target_type, &built.content)?;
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

/// Duplicates a living page. The pre-read and search computation are
/// bare (no transaction), exactly as Bun; the repository copies
/// outgoing links inside the duplicate's own transaction, so a
/// link-copy failure rolls the copy back entirely.
pub async fn duplicate_page(worker: &DbWorker, id: &str) -> PageResult<Option<Page>> {
  let id = id.to_string();
  repo::run(worker, move |conn| {
    let Some(source) = repo::get_page_core(conn, &id)? else {
      return Ok(None);
    };
    let search_content =
      search_content_for_page_core(conn, &source.page_type, &source.content)?;
    repo::duplicate_page_core(conn, &id, Some(&search_content))
  })
  .await
}

// ---------------------------------------------------------------------------
// Hierarchy moves (single + batch)
// ---------------------------------------------------------------------------

/// Transactional hierarchy move (delegates to the repository core,
/// which owns the transaction and all hierarchy validation).
pub async fn move_page(
  worker: &DbWorker,
  page_id: &str,
  new_parent_id: Option<&str>,
  new_position: i64,
) -> PageResult<MovePageResult> {
  repo::move_page(worker, page_id, new_parent_id, new_position).await
}

/// Moves several pages in ONE write transaction, reusing the exact
/// per-page core the single move uses, so a batch can never diverge
/// from single-page behaviour. Normalization happens before anything
/// moves: duplicate ids keep their first move, and any move whose page
/// is a descendant of another moved page is dropped (the ancestor move
/// wins — the descendant rides along inside the subtree). Survivors
/// are applied in input order; each core validates against the state
/// left by the previous moves, so a combination that would create a
/// cycle throws and the single transaction rolls the whole batch back
/// — all-or-nothing. Returns the ids actually moved, in input order.
pub async fn move_pages(
  worker: &DbWorker,
  moves: &[BatchMovePageInput],
) -> PageResult<Vec<String>> {
  for mv in moves {
    mv.validate()?;
  }
  let moves = moves.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      // Dedupe by page id, preserving first-seen input order.
      let mut requested: Vec<BatchMovePageInput> = Vec::new();
      let mut seen: HashSet<String> = HashSet::new();
      for mv in &moves {
        if seen.insert(mv.id.clone()) {
          requested.push(mv.clone());
        }
      }
      let requested_ids: HashSet<&str> = requested.iter().map(|m| m.id.as_str()).collect();

      let mut survivors: Vec<BatchMovePageInput> = Vec::new();
      for mv in &requested {
        // An unknown (or trashed) page is a 404, never a silent skip.
        if repo::get_page_core(c, &mv.id)?.is_none() {
          return Err(PageError::Hierarchy {
            message: "Page not found".to_string(),
            status: 404,
          });
        }
        // Drop any move whose living ancestor chain reaches another
        // requested page. Membership is checked against the original
        // requested set, so a grandchild is dropped even when its
        // intermediate parent is also dropped. The visited set bounds
        // the walk if the stored hierarchy were ever cyclic.
        let mut dropped = false;
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(mv.id.clone());
        let mut cursor = repo::get_parent_id_core(c, &mv.id)?;
        while let Some(Some(parent_id)) = cursor {
          if requested_ids.contains(parent_id.as_str()) {
            dropped = true;
            break;
          }
          if visited.contains(&parent_id) {
            break;
          }
          visited.insert(parent_id.clone());
          cursor = repo::get_parent_id_core(c, &parent_id)?;
        }
        if !dropped {
          survivors.push(mv.clone());
        }
      }

      let mut moved_ids: Vec<String> = Vec::new();
      for mv in &survivors {
        repo::move_page_core(c, &mv.id, mv.new_parent_id.as_deref(), mv.new_position)?;
        moved_ids.push(mv.id.clone());
      }
      Ok(moved_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Soft delete (single + batch, deepest-first)
// ---------------------------------------------------------------------------

/// Moves one living page to Trash: pre-delete revision, child
/// promotion, search-row and outgoing-link removal, and the
/// `page.trash` operation row, in one transaction. Returns false when
/// no living page exists.
pub async fn soft_delete_page(
  worker: &DbWorker,
  id: &str,
  actor: Option<RecoveryActor>,
) -> PageResult<bool> {
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_core(c, &id)? else {
        return Ok(false);
      };
      let search_content =
        search_content_for_page_core(c, &existing.page_type, &existing.content)?;
      let Some(revision_id) =
        repo::soft_delete_page_core(c, &id, &search_content, resolved_actor)?
      else {
        return Ok(false);
      };
      log_operation_core(
        c,
        OperationKind::PageTrash,
        Some(&id),
        Some(&revision_id),
        resolved_actor,
      )?;
      Ok(true)
    })
  })
  .await
}

/// Ancestor count over the living parent chain (Bun `depthOf` in
/// `softDeletePages`): the visited set bounds the walk if the stored
/// hierarchy were ever cyclic.
fn living_depth(conn: &mut Connection, id: &str) -> PageResult<usize> {
  let mut depth = 0usize;
  let mut visited: HashSet<String> = HashSet::new();
  visited.insert(id.to_string());
  let mut cursor = repo::get_parent_id_core(conn, id)?;
  while let Some(Some(parent_id)) = cursor {
    if visited.contains(&parent_id) {
      break;
    }
    visited.insert(parent_id.clone());
    depth += 1;
    cursor = repo::get_parent_id_core(conn, &parent_id)?;
  }
  Ok(depth)
}

/// Moves several pages to Trash in ONE write transaction, reusing the
/// exact per-page core the single soft delete uses. Normalization
/// happens before anything is deleted: ids are deduped and unknown or
/// already-trashed ids are dropped, but an explicitly requested living
/// descendant is NEVER dropped just because an ancestor is also in the
/// batch (ADR-059). Survivors are trashed DEEPEST-FIRST (depth =
/// ancestor count, computed before any deletion; ties keep input
/// order). Returns the ids actually trashed, in deepest-first order;
/// an all-unknown batch returns an empty list rather than failing.
pub async fn soft_delete_pages(
  worker: &DbWorker,
  ids: &[String],
  actor: Option<RecoveryActor>,
) -> PageResult<Vec<String>> {
  let resolved_actor = resolve_actor(actor);
  let ids = ids.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      // Dedupe, preserving first-seen input order.
      let mut requested: Vec<String> = Vec::new();
      let mut seen: HashSet<String> = HashSet::new();
      for id in &ids {
        if seen.insert(id.clone()) {
          requested.push(id.clone());
        }
      }
      // Living pages only: `get_page_core` already excludes trashed
      // rows, so an unknown or already-trashed id never enters the set.
      let mut living: HashSet<String> = HashSet::new();
      for id in &requested {
        if repo::get_page_core(c, id)?.is_some() {
          living.insert(id.clone());
        }
      }
      let mut survivors: Vec<(String, usize, usize)> = Vec::new();
      for (index, id) in requested.iter().enumerate() {
        if living.contains(id) {
          survivors.push((id.clone(), index, living_depth(c, id)?));
        }
      }
      survivors.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));

      let mut trashed_ids: Vec<String> = Vec::new();
      for (id, _, _) in &survivors {
        let Some(existing) = repo::get_page_core(c, id)? else {
          continue;
        };
        let search_content =
          search_content_for_page_core(c, &existing.page_type, &existing.content)?;
        let Some(revision_id) =
          repo::soft_delete_page_core(c, id, &search_content, resolved_actor)?
        else {
          continue;
        };
        log_operation_core(
          c,
          OperationKind::PageTrash,
          Some(id),
          Some(&revision_id),
          resolved_actor,
        )?;
        trashed_ids.push(id.clone());
      }
      Ok(trashed_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Backlinks and list merges
// ---------------------------------------------------------------------------

/// One backlink/outgoing-link entry with its snippet (`BacklinkEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklinkEntry {
  pub id: String,
  pub title: String,
  pub snippet: Option<String>,
}

/// Living pages whose Rich Note content links to `target_id`, each with
/// a short snippet of the surrounding inline text.
pub async fn list_backlinks(
  worker: &DbWorker,
  target_id: &str,
) -> PageResult<Vec<BacklinkEntry>> {
  let target_id = target_id.to_string();
  repo::run(worker, move |conn| {
    let rows = repo::list_backlinks_core(conn, &target_id)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
      let content = repo::get_page_core(conn, &row.id)?
        .map(|p| p.content)
        .unwrap_or_default();
      out.push(BacklinkEntry {
        id: row.id,
        title: row.title,
        snippet: find_link_context(&content, &target_id),
      });
    }
    Ok(out)
  })
  .await
}

/// Living pages this page links to (outgoing relationships). Snippets
/// are always `None` (Bun parity).
pub async fn list_outgoing_links(
  worker: &DbWorker,
  source_id: &str,
) -> PageResult<Vec<BacklinkEntry>> {
  let source_id = source_id.to_string();
  repo::run(worker, move |conn| {
    let rows = repo::list_outgoing_links_core(conn, &source_id)?;
    Ok(rows
      .into_iter()
      .map(|row| BacklinkEntry {
        id: row.id,
        title: row.title,
        snippet: None,
      })
      .collect())
  })
  .await
}

/// Lists living pages with backlink counts merged onto each DTO: ONE
/// aggregate query over this list window's ids (both repository
/// branches flow through here, so neither can drift). Never per-row.
pub async fn list_pages(
  worker: &DbWorker,
  options: &ListPagesOptions,
) -> PageResult<PageListResult> {
  let options = options.clone();
  repo::run(worker, move |conn| {
    let mut result = repo::list_pages_core(conn, &options)?;
    let ids: Vec<String> = result.pages.iter().map(|p| p.id.clone()).collect();
    let counts = repo::count_backlinks_by_target_core(conn, &ids)?;
    for page in &mut result.pages {
      page.backlink_count = Some(counts.get(&page.id).copied().unwrap_or(0));
    }
    Ok(result)
  })
  .await
}

/// All soft-deleted pages, newest-deleted first.
pub async fn list_trashed_pages(worker: &DbWorker) -> PageResult<PageListResult> {
  repo::list_trashed_pages(worker).await
}

// ---------------------------------------------------------------------------
// Restore (single, living-page undo, batch shallowest-first)
// ---------------------------------------------------------------------------

/// Input for [`restore_page`] (`RestorePageInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestorePageInput {
  /// When present, use the revision-backed path; otherwise the legacy
  /// fallback.
  pub revision_id: Option<String>,
  pub actor: Option<RecoveryActor>,
  /// Trash restoration only: refuse a living page instead of letting a
  /// stale pre-delete revision undo it. The history UI's
  /// explicit-revision restore deliberately omits this flag so
  /// living-page undo keeps working.
  pub require_trashed: bool,
}

/// Restores ONE trashed page inside the caller's transaction, using
/// the exact steps the single trash restore has always used: resolve
/// the pre-delete snapshot when one is named, validate it whole before
/// any write, capture the current trashed state as a `before_restore`
/// revision so the restore itself is undoable, hand the
/// hierarchy/link/search recovery to `repo::restore_page_core`, and
/// log the operation. A throw (expired or corrupt snapshot) propagates
/// so the caller rolls back. Returns `None` when the page is missing
/// or not trashed. Caller owns the transaction.
fn restore_trashed_page_core(
  conn: &mut Connection,
  id: &str,
  actor: RecoveryActor,
  revision_id: Option<&str>,
  restore_identity: bool,
) -> PageResult<Option<Page>> {
  let Some(existing) = repo::get_page_including_trashed(conn, id)? else {
    return Ok(None);
  };
  if existing.deleted_at.is_none() {
    return Ok(None);
  }
  let page_type = existing.page_type;
  let current_content = existing.content.clone();

  let mut revision: Option<RevisionSnapshot> = None;
  let mut children: Option<Vec<ChildSnapshot>> = None;
  let mut links: Option<Vec<String>> = None;
  let search_content: String;

  if let Some(revision_id) = revision_id {
    let found = repo::get_revision_core(conn, revision_id, id)?;
    let Some(found) = found else {
      return Err(PageError::RecoveryDataExpired);
    };
    if is_expired(&found.captured_at) {
      return Err(PageError::RecoveryDataExpired);
    }
    // Validate every required snapshot field BEFORE any mutation. A
    // partial or corrupt snapshot is treated exactly like an expired
    // one: 410, no writes, no half-restored page.
    if found.search_content.is_none()
      || found.children_snapshot.is_none()
      || found.links_snapshot.is_none()
    {
      return Err(PageError::RecoveryDataExpired);
    }
    let parsed_children: Vec<ChildSnapshot> = serde_json::from_str(
      found.children_snapshot.as_deref().expect("checked above"),
    )
    .map_err(|_| PageError::RecoveryDataExpired)?;
    let parsed_links: Vec<String> = serde_json::from_str(
      found.links_snapshot.as_deref().expect("checked above"),
    )
    .map_err(|_| PageError::RecoveryDataExpired)?;
    children = Some(parsed_children);
    links = Some(parsed_links);
    // The snapshot's search text is immutable history and may carry
    // text from an attachment that has since been trashed. Recompute
    // from the restored content under CURRENT attachment visibility;
    // leave the revision row untouched.
    search_content = search_content_for_page_core(conn, &found.page_type, &found.content)?;
    revision = Some(found);
  } else {
    search_content = search_content_for_page_core(conn, &page_type, &current_content)?;
  }

  // Capture the current trashed state so the restore itself is undoable.
  let current_search = search_content_for_page_core(conn, &page_type, &current_content)?;
  let before_revision_id = capture_revision_core(
    conn,
    &existing,
    &current_search,
    RevisionCaptureKind::BeforeRestore,
    actor,
    None,
    None,
  )?;

  let page = repo::restore_page_core(
    conn,
    id,
    &RestorePageCoreOptions {
      revision: revision.clone(),
      children,
      links,
      search_content: Some(search_content),
      restore_identity,
      actor,
    },
  )?;
  let Some(page) = page else {
    return Ok(None);
  };
  log_operation_core(
    conn,
    if revision.is_some() {
      OperationKind::PageRevisionRestore
    } else {
      OperationKind::PageRestore
    },
    Some(id),
    Some(&before_revision_id),
    actor,
  )?;
  Ok(Some(page))
}

/// Restores a page: a trashed page returns to living (revision-backed
/// when a snapshot is named, legacy fallback otherwise); a living page
/// is undone to a named prior revision. `require_trashed` refuses a
/// living page outright. An expired, missing or corrupt snapshot is
/// [`PageError::RecoveryDataExpired`] (410) with no mutation.
pub async fn restore_page(
  worker: &DbWorker,
  id: &str,
  input: &RestorePageInput,
) -> PageResult<Option<Page>> {
  let resolved_actor = resolve_actor(input.actor);
  let id = id.to_string();
  let revision_id = input.revision_id.clone();
  let require_trashed = input.require_trashed;
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      let Some(existing) = repo::get_page_including_trashed(c, &id)? else {
        return Ok(None);
      };
      // A trash restore has no business touching a living page.
      if require_trashed && existing.deleted_at.is_none() {
        return Ok(None);
      }
      let page_type = existing.page_type;
      let current_content = existing.content.clone();

      if existing.deleted_at.is_none() {
        // Living page: the only valid operation is an undo to a prior
        // revision. The legacy fallback is exclusively for pre-015
        // trash, where no snapshot was captured.
        let Some(revision_id) = &revision_id else {
          return Ok(None);
        };
        let Some(revision) = repo::get_revision_core(c, revision_id, &id)? else {
          return Err(PageError::RecoveryDataExpired);
        };
        if is_expired(&revision.captured_at) || revision.search_content.is_none() {
          return Err(PageError::RecoveryDataExpired);
        }
        // Capture the current living state so the undo itself is undoable.
        let current_search =
          search_content_for_page_core(c, &page_type, &current_content)?;
        let before_revision_id = capture_revision_core(
          c,
          &existing,
          &current_search,
          RevisionCaptureKind::BeforeRestore,
          resolved_actor,
          None,
          None,
        )?;
        // Recompute search text under CURRENT attachment visibility;
        // the revision row itself is never mutated.
        let restored_search =
          search_content_for_page_core(c, &revision.page_type, &revision.content)?;
        let page = repo::restore_living_page_core(
          c,
          &id,
          &RestoreLivingPageCoreOptions {
            // Outgoing links are a derived index of the canonical
            // content: derive them from the revision's own content,
            // the same rule updatePage uses.
            links: extract_page_links(&revision.content),
            search_content: restored_search,
            revision,
          },
        )?;
        let Some(page) = page else {
          return Ok(None);
        };
        log_operation_core(
          c,
          OperationKind::PageRevisionRestore,
          Some(&id),
          Some(&before_revision_id),
          resolved_actor,
        )?;
        Ok(Some(page))
      } else {
        // Trashed page. A normal trash restore (requireTrashed) keeps
        // the row's identity; an explicit undo to a named revision
        // overwrites it with the snapshot's values, NULL included.
        restore_trashed_page_core(
          c,
          &id,
          resolved_actor,
          revision_id.as_deref(),
          !require_trashed,
        )
      }
    })
  })
  .await
}

/// Stored `parent_id`/`deleted_at` for the batch-restore depth walk
/// (trashed rows included, exactly as Bun reads them).
fn stored_parent_and_deleted(
  conn: &mut Connection,
  id: &str,
) -> PageResult<Option<(Option<String>, Option<String>)>> {
  let row = conn
    .query_row(
      "SELECT parent_id, deleted_at FROM pages WHERE id = ?",
      params![id],
      |row| {
        Ok((
          row.get::<_, Option<String>>(0)?,
          row.get::<_, Option<String>>(1)?,
        ))
      },
    )
    .optional()?;
  Ok(row.map(|(parent, deleted)| (parent.filter(|s| !s.is_empty()), deleted)))
}

/// Restores several trashed pages in ONE write transaction, reusing
/// the exact per-page core the single trash restore uses. The batch
/// resolves the newest pre-delete snapshot per page inside the
/// transaction. A throw (expired/corrupt snapshot) rolls the whole
/// batch back — all-or-nothing.
///
/// Normalization happens before anything is restored: ids are deduped
/// and unknown or not-trashed ids are dropped (an all-unknown batch
/// returns an empty list). Survivors are restored SHALLOWEST-FIRST
/// (depth = ancestor count over the stored `parent_id` chain, trashed
/// rows included, computed before any restore; ties keep input order),
/// the opposite of batch-delete's deepest-first, so a restored parent
/// is living again before its restored children land under it.
/// Returns the ids actually restored, in shallowest-first order.
pub async fn restore_pages(
  worker: &DbWorker,
  ids: &[String],
  actor: Option<RecoveryActor>,
) -> PageResult<Vec<String>> {
  let resolved_actor = resolve_actor(actor);
  let ids = ids.to_vec();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      // Dedupe, preserving first-seen input order.
      let mut requested: Vec<String> = Vec::new();
      let mut seen: HashSet<String> = HashSet::new();
      for id in &ids {
        if seen.insert(id.clone()) {
          requested.push(id.clone());
        }
      }
      // Trashed pages only, with depth computed BEFORE anything is
      // restored (a restore rewrites parent_id/position). The walk
      // reads stored parent_id rows directly — trashed ancestors
      // included — and the visited set bounds it if the stored
      // hierarchy were ever cyclic.
      let mut candidates: Vec<(String, usize, usize)> = Vec::new();
      for (index, id) in requested.iter().enumerate() {
        let Some((parent_id, deleted_at)) = stored_parent_and_deleted(c, id)? else {
          continue;
        };
        if deleted_at.is_none() {
          continue;
        }
        let mut depth = 0usize;
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(id.clone());
        let mut cursor = parent_id;
        while let Some(parent) = cursor {
          if visited.contains(&parent) {
            break;
          }
          visited.insert(parent.clone());
          depth += 1;
          cursor = stored_parent_and_deleted(c, &parent)?
            .and_then(|(p, _)| p);
        }
        candidates.push((id.clone(), index, depth));
      }
      candidates.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)));

      let mut restored_ids: Vec<String> = Vec::new();
      for (id, _, _) in &candidates {
        let revision_id = repo::find_latest_pre_delete_revision_core(c, id)?
          .map(|r| r.id);
        let page = restore_trashed_page_core(
          c,
          id,
          resolved_actor,
          revision_id.as_deref(),
          false,
        )?;
        if page.is_some() {
          restored_ids.push(id.clone());
        }
      }
      Ok(restored_ids)
    })
  })
  .await
}

// ---------------------------------------------------------------------------
// Permanent delete, revision history, retention prune
// ---------------------------------------------------------------------------

/// Permanently deletes a soft-deleted page: revision history and
/// operations for the page are purged, one metadata-only
/// `page.permanent_delete` event is recorded, then the search row and
/// page row go. One transaction. Returns false when the page is
/// missing or still living.
pub async fn permanently_delete_page(
  worker: &DbWorker,
  id: &str,
  actor: Option<RecoveryActor>,
) -> PageResult<bool> {
  let resolved_actor = resolve_actor(actor);
  let id = id.to_string();
  repo::run(worker, move |conn| {
    repo::with_immediate_tx(conn, |c| {
      repo::permanently_delete_page_core(c, &id, resolved_actor)
    })
  })
  .await
}

/// Bounded newest-first revision history for one page. The limit
/// defaults to [`MAX_PAGE_REVISIONS_PER_PAGE`], as in Bun.
pub async fn list_page_revisions(
  worker: &DbWorker,
  id: &str,
  limit: Option<i64>,
) -> PageResult<Vec<RevisionSnapshot>> {
  let limit = limit.unwrap_or(MAX_PAGE_REVISIONS_PER_PAGE);
  repo::list_revisions(worker, id, limit).await
}

/// Id of the newest usable pre-delete snapshot, when one exists. The
/// normal trash-restore route uses it so hierarchy, links and search
/// text come back; pages trashed before migration 015 have no snapshot
/// and fall back to legacy.
pub async fn latest_pre_delete_revision_id(
  worker: &DbWorker,
  id: &str,
) -> PageResult<Option<String>> {
  Ok(repo::find_latest_pre_delete_revision(worker, id)
    .await?
    .map(|r| r.id))
}

/// Bounded newest-first recent operations for the recovery view.
pub async fn list_recovery_operations(
  worker: &DbWorker,
  limit: i64,
) -> PageResult<Vec<OperationRecord>> {
  repo::list_operations(worker, limit).await
}

/// One transactional retention pass; call once at startup. The cutoff
/// (`now - RECOVERY_RETENTION_DAYS`) is computed here, exactly as Bun
/// computes it in the service before delegating to the repository.
pub async fn prune_recovery_data(worker: &DbWorker) -> PageResult<PruneResult> {
  let cutoff = (chrono::Utc::now() - chrono::Duration::days(RECOVERY_RETENTION_DAYS))
    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
    .to_string();
  repo::prune_recovery_data(worker, &cutoff, MAX_PAGE_REVISIONS_PER_PAGE).await
}

// ---------------------------------------------------------------------------
// Targeted diagram edit (route composition, service-owned)
// ---------------------------------------------------------------------------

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
  if version < 1 {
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
