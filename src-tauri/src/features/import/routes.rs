//! Import HTTP routes (plan Phase 7) — port of `src/server/routes/import.ts`
//! mounted at `/api/import`, plus the bounded multipart reader both upload
//! routes share.
//!
//! | Bun route | Rust |
//! |---|---|
//! | `POST /api/import` (ai-safe) | `import_file` |
//! | `POST /api/import/preview` | `preview_import` (undocumented) |
//! | `DELETE /api/import/preview/{id}` | `discard_preview` (undocumented) |
//! | `POST /api/import/confirm` | `confirm_import` (undocumented) |
//! | `POST /api/import/file-note-revision` | `file_note_revision` (undocumented) |
//!
//! Order inside every route is Bun's and load-bearing: the same-origin guard
//! (app-wide middleware, as Bun's app-level guard fires first), then the
//! 100 MiB body limit, then the multipart media-type check (import family
//! only), then field validation, then detection/conversion, then the write
//! transaction.

use super::models::{
    AttachToPage, ImportIntent, IngestDependencies, IngestFileInput, IngestRejectionReason,
    PreparedImport,
};
use super::pipeline::{self, CommitError};
use crate::core::config;
use crate::core::error::{
    internal_error_response, json_error_with_code, not_found_response,
};
use crate::core::state::AppState;
use crate::features::attachments::models::{AttachmentRecord, ImportSourceRecord};
use crate::features::attachments::service as attachments_service;
use crate::features::pages::diagrams::parse_rich_content;
use crate::features::pages::models::{
    is_schema_uuid, NoteColor, NoteIcon, Page, PageType,
};
use crate::features::pages::routes::{check_title, enum_error, received};
use crate::http::read_json_with_limit;
use axum::{
    body::Body,
    extract::{FromRequest, Multipart, Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Bounded multipart reading (the shared reader both upload routes use)
// ---------------------------------------------------------------------------

/// One multipart file part.
#[derive(Debug, Clone)]
pub struct MultipartFile {
    pub field_name: String,
    pub file_name: String,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

/// One multipart value: a text field or a file part.
#[derive(Debug, Clone)]
pub enum MultipartValue {
    Text(String),
    File(MultipartFile),
}

/// Every part of a multipart body, in submission order.
#[derive(Debug, Default)]
pub struct MultipartForm {
    values: Vec<(String, MultipartValue)>,
}

impl MultipartForm {
    /// The last value for a key: Hono's non-`all` `parseBody` overwrites.
    pub fn last_value(&self, name: &str) -> Option<&MultipartValue> {
        self.values
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    /// The last file under a key (non-`all` semantics).
    pub fn last_file(&self, name: &str) -> Option<&MultipartFile> {
        match self.last_value(name) {
            Some(MultipartValue::File(file)) => Some(file),
            _ => None,
        }
    }

    /// Every file under a key, in submission order (`all: true` semantics).
    pub fn files(&self, name: &str) -> Vec<&MultipartFile> {
        self.values
            .iter()
            .filter(|(key, _)| key == name)
            .filter_map(|(_, value)| match value {
                MultipartValue::File(file) => Some(file),
                MultipartValue::Text(_) => None,
            })
            .collect()
    }

    /// The first text value under a key (`firstString` over Hono's all-mode
    /// array: the first occurrence decides, and a file there yields nothing).
    pub fn first_text(&self, name: &str) -> Option<String> {
        match self.values.iter().find(|(key, _)| key == name) {
            Some((_, MultipartValue::Text(text))) => Some(text.clone()),
            _ => None,
        }
    }

    /// The last text value under a key (non-`all` semantics).
    pub fn last_text(&self, name: &str) -> Option<String> {
        match self.last_value(name) {
            Some(MultipartValue::Text(text)) => Some(text.clone()),
            _ => None,
        }
    }
}

/// Why a multipart read stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartReadError {
    /// The body exceeds the route's byte ceiling (checked before buffering).
    TooLarge,
    /// The route requires `multipart/form-data`.
    WrongMediaType,
    /// The multipart body could not be parsed.
    Malformed,
}

/// Whether a route checks the media type before parsing (the import family
/// does; the attachment upload route does not, exactly as Bun).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartPolicy {
    ParseOnlyMultipart,
    RequireMultipart,
}

/// JS `parseInt(raw, 10)`: leading whitespace, optional sign, digit prefix;
/// `None` is `NaN` (every comparison against it is false).
fn parse_int_js(raw: &str) -> Option<f64> {
    let trimmed = raw.trim_start();
    let mut chars = trimmed.chars().peekable();
    let mut sign = 1.0f64;
    if let Some(first) = chars.peek() {
        match first {
            '+' => {
                chars.next();
            }
            '-' => {
                sign = -1.0;
                chars.next();
            }
            _ => {}
        }
    }
    let mut digits = String::new();
    while let Some(ch) = chars.peek() {
        if ch.is_ascii_digit() {
            digits.push(*ch);
            chars.next();
        } else {
            break;
        }
    }
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok().map(|value| sign * value)
}

/// Reads a multipart body under Bun's exact `bodyLimit` semantics:
///
/// 1. when a `Content-Length` is present and there is no
///    `Transfer-Encoding`, `parseInt(content-length) > max` refuses
///    **before** the body is read;
/// 2. otherwise the body is read with a running byte ceiling and refused
///    the moment it crosses `max` (never fully buffered past it);
/// 3. only then is the media type considered and the form parsed.
///
/// The body is buffered once (Bun's `parseBody` buffers it whole too) and
/// parsed with axum's multipart reader, so no second multipart parser is
/// introduced.
pub async fn read_multipart_with_limit(
    req: Request,
    max_bytes: usize,
    policy: MultipartPolicy,
) -> Result<MultipartForm, MultipartReadError> {
    let headers = req.headers().clone();
    let has_transfer_encoding = headers.contains_key(header::TRANSFER_ENCODING);
    if !has_transfer_encoding {
        if let Some(raw) = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
        {
            if let Some(declared) = parse_int_js(raw) {
                if declared > max_bytes as f64 {
                    return Err(MultipartReadError::TooLarge);
                }
            }
        }
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let essence = content_type
        .as_deref()
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if essence != "multipart/form-data" {
        // Bun's import routes test `startsWith('multipart/form-data')`; a body
        // whose media type merely starts with it reaches Hono's parseBody,
        // which returns {} for anything that is not exactly multipart.
        if policy == MultipartPolicy::RequireMultipart
            && !essence.starts_with("multipart/form-data")
        {
            return Err(MultipartReadError::WrongMediaType);
        }
        // Hono's parseBody returns {} for any other media type; the route then
        // reports the missing file.
        return Ok(MultipartForm::default());
    }

    let bytes = axum::body::to_bytes(req.into_body(), max_bytes)
        .await
        .map_err(|_| MultipartReadError::TooLarge)?;
    let mut rebuilt = Request::new(Body::from(bytes));
    *rebuilt.headers_mut() = headers;
    let mut multipart = Multipart::from_request(rebuilt, &())
        .await
        .map_err(|_| MultipartReadError::Malformed)?;
    let mut form = MultipartForm::default();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| MultipartReadError::Malformed)?
    {
        let field_name = field.name().unwrap_or("").to_string();
        let file_name = field.file_name().map(str::to_string);
        let content_type = field.content_type().map(str::to_string);
        let data = field
            .bytes()
            .await
            .map_err(|_| MultipartReadError::Malformed)?;
        match file_name {
            Some(file_name) => form.values.push((
                field_name.clone(),
                MultipartValue::File(MultipartFile {
                    field_name,
                    file_name,
                    // FormData's File.type is "" when the part declares no
                    // Content-Type; the ingest hint logic keys on that empty
                    // string exactly as Bun's `file.type` does.
                    content_type: Some(content_type.unwrap_or_default()),
                    bytes: data.to_vec(),
                }),
            )),
            None => form.values.push((
                field_name,
                MultipartValue::Text(String::from_utf8_lossy(&data).into_owned()),
            )),
        }
    }
    Ok(form)
}

// ---------------------------------------------------------------------------
// Field validation (ImportFieldsSchema, FileNoteRevisionFieldsSchema)
// ---------------------------------------------------------------------------

/// The text fields of the import multipart body.
#[derive(Debug, Default, Clone)]
struct ImportFields {
    title: Option<String>,
    parent_id: Option<String>,
    source: Option<String>,
    intent: Option<ImportIntent>,
    target_type: Option<PageType>,
    icon: Option<NoteIcon>,
    color: Option<NoteColor>,
    items: Option<String>,
}

fn icon_enum_error() -> String {
    enum_error(&[
        "note", "book", "star", "heart", "idea", "question", "warning", "check", "code", "file",
        "folder", "calendar", "link", "photo", "music", "rocket",
    ])
}

fn color_enum_error() -> String {
    enum_error(&[
        "gray", "red", "pink", "grape", "violet", "blue", "cyan", "teal", "green", "lime",
        "yellow", "orange",
    ])
}

fn page_type_enum_error() -> String {
    enum_error(&[
        "rich", "html", "diagram", "markdown", "code", "file", "render",
    ])
}

/// Which occurrence of a repeated multipart text field wins.
///
/// Hono's `parseBody` overwrites with the **last** value, which is what the
/// single-file route reads (`body.title`). The preview route parses with
/// `{ all: true }` and takes the **first** string of each key
/// (`firstString`, `routes/import.ts:185-193`), so the two routes genuinely
/// disagree and the difference is preserved rather than unified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldValuePolicy {
    Last,
    First,
}

fn field_text(form: &MultipartForm, name: &str, policy: FieldValuePolicy) -> Option<String> {
    match policy {
        FieldValuePolicy::Last => form.last_text(name),
        FieldValuePolicy::First => form.first_text(name),
    }
}

/// Validates the import text fields in schema declaration order
/// (`ImportFieldsSchema`, `routes/import.ts:86-100`). Unknown fields are
/// stripped, as Zod's default object does.
fn validate_import_fields(
    form: &MultipartForm,
    policy: FieldValuePolicy,
) -> Result<ImportFields, String> {
    let mut fields = ImportFields::default();
    if let Some(title) = field_text(form, "title", policy) {
        check_title(&title)?;
        fields.title = Some(title);
    }
    if let Some(parent_id) = field_text(form, "parentId", policy) {
        if !is_schema_uuid(&parent_id) {
            return Err("Invalid UUID".to_string());
        }
        fields.parent_id = Some(parent_id);
    }
    fields.source = field_text(form, "source", policy);
    if let Some(intent) = field_text(form, "intent", policy) {
        fields.intent = Some(ImportIntent::from_str_exact(&intent).ok_or_else(|| {
            enum_error(&["convert", "attach", "file-note"])
        })?);
    }
    if let Some(target) = field_text(form, "targetType", policy) {
        fields.target_type =
            Some(PageType::from_str_exact(&target).ok_or_else(page_type_enum_error)?);
    }
    if let Some(icon) = field_text(form, "icon", policy) {
        fields.icon = Some(NoteIcon::from_str_exact(&icon).ok_or_else(icon_enum_error)?);
    }
    if let Some(color) = field_text(form, "color", policy) {
        fields.color = Some(NoteColor::from_str_exact(&color).ok_or_else(color_enum_error)?);
    }
    fields.items = field_text(form, "items", policy);
    Ok(fields)
}

/// One per-item override (`ImportItemFieldsSchema`).
#[derive(Debug, Clone, Default)]
struct ImportItemFields {
    title: Option<String>,
    intent: Option<ImportIntent>,
    target_type: Option<PageType>,
    target_page_id: Option<String>,
    expected_version: Option<i64>,
    content: Option<String>,
}

/// Parses the optional JSON `items` field into index-aligned overrides
/// (`parseItems`, `routes/import.ts:102-116`).
fn parse_items(text: Option<&str>) -> Result<Vec<ImportItemFields>, String> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let raw: Value = serde_json::from_str(text)
        .map_err(|_| "The import items must be valid JSON.".to_string())?;
    let Value::Array(items) = raw else {
        return Err(format!(
            "Invalid input: expected array, received {}",
            received(Some(&raw))
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in &items {
        let Value::Object(object) = item else {
            return Err(format!(
                "Invalid input: expected object, received {}",
                received(Some(item))
            ));
        };
        let mut fields = ImportItemFields::default();
        if let Some(value) = object.get("title") {
            let title = expected_json_string(value)?;
            check_title(&title)?;
            fields.title = Some(title);
        }
        if let Some(value) = object.get("intent") {
            let text = expected_json_string(value)?;
            fields.intent = Some(
                ImportIntent::from_str_exact(&text)
                    .ok_or_else(|| enum_error(&["convert", "attach", "file-note"]))?,
            );
        }
        if let Some(value) = object.get("targetType") {
            let text = expected_json_string(value)?;
            fields.target_type =
                Some(PageType::from_str_exact(&text).ok_or_else(page_type_enum_error)?);
        }
        if let Some(value) = object.get("targetPageId") {
            let text = expected_json_string(value)?;
            if !is_schema_uuid(&text) {
                return Err("Invalid UUID".to_string());
            }
            fields.target_page_id = Some(text);
        }
        if let Some(value) = object.get("expectedVersion") {
            fields.expected_version = Some(expected_json_int(value, 1)?);
        }
        if let Some(value) = object.get("content") {
            fields.content = Some(expected_json_string(value)?);
        }
        out.push(fields);
    }
    Ok(out)
}

fn expected_json_string(value: &Value) -> Result<String, String> {
    match value.as_str() {
        Some(text) => Ok(text.to_string()),
        None => Err(format!(
            "Invalid input: expected string, received {}",
            received(Some(value))
        )),
    }
}

fn expected_json_int(value: &Value, minimum: i64) -> Result<i64, String> {
    if value.as_number().is_none() {
        return Err(format!(
            "Invalid input: expected number, received {}",
            received(Some(value))
        ));
    }
    let Some(number) = value.as_number() else {
        unreachable!()
    };
    let Some(int) = number
        .as_i64()
        .or_else(|| number.as_u64().and_then(|v| i64::try_from(v).ok()))
        .or_else(|| number.as_f64().filter(|f| f.is_finite() && f.fract() == 0.0).map(|f| f as i64))
    else {
        return Err("Invalid input: expected int, received number".to_string());
    };
    if int < minimum {
        return Err(format!(
            "Too small: expected number to be >={minimum}"
        ));
    }
    Ok(int)
}

/// Resolved per-file options after applying an item override to the
/// top-level fields (`ResolvedImportOptions`).
#[derive(Debug, Default, Clone)]
struct ResolvedImportOptions {
    intent: Option<ImportIntent>,
    target_type: Option<PageType>,
    title: Option<String>,
    content: Option<String>,
    attach_to_page: Option<AttachToPage>,
}

fn resolve_options(base: &ImportFields, item: Option<&ImportItemFields>) -> ResolvedImportOptions {
    let intent = item.and_then(|i| i.intent).or(base.intent);
    let target_type = item.and_then(|i| i.target_type).or(base.target_type);
    let title = item.and_then(|i| i.title.clone()).or_else(|| base.title.clone());
    let content = item.and_then(|i| i.content.clone());
    let attach_to_page = match (intent, item) {
        (Some(ImportIntent::Attach), Some(item)) => match (&item.target_page_id, item.expected_version)
        {
            (Some(page_id), Some(expected_version)) => Some(AttachToPage {
                page_id: page_id.clone(),
                expected_version,
            }),
            _ => None,
        },
        _ => None,
    };
    ResolvedImportOptions {
        intent,
        target_type,
        title,
        content,
        attach_to_page,
    }
}

/// The source used when the client omits the optional `source` field.
const DEFAULT_SOURCE_TEXT: &str = r#"{"kind":"file"}"#;

/// Parses the optional JSON `source` field before any bytes are examined
/// (`parseSource`, `routes/import.ts:163-183`). Returns the error and code.
fn parse_source(text: &str) -> Result<(), (String, &'static str)> {
    let raw: Value = serde_json::from_str(text)
        .map_err(|_| ("The import source must be valid JSON.".to_string(), "invalid_field"))?;
    let Value::Object(object) = &raw else {
        return Err((
            format!(
                "Invalid input: expected object, received {}",
                received(Some(&raw))
            ),
            "invalid_field",
        ));
    };
    match object.get("kind").and_then(Value::as_str) {
        Some("file") => Ok(()),
        Some("paste") | Some("api") => Err((
            "This import source is not supported.".to_string(),
            "unsupported_source",
        )),
        _ => Err((
            "Invalid discriminator value. Expected 'file' | 'paste' | 'api'".to_string(),
            "invalid_field",
        )),
    }
}

// ---------------------------------------------------------------------------
// Response helpers
// ---------------------------------------------------------------------------

fn attachment_json(record: &AttachmentRecord) -> Value {
    json!({
        "id": record.id,
        "mimeType": record.mime_type,
        "byteSize": record.byte_size,
        "kind": record.kind.as_str(),
        "extractedText": record.extracted_text,
        "originalName": record.original_name,
        "checksum": record.checksum,
        "createdAt": record.created_at,
        "deletedAt": record.deleted_at,
    })
}

fn provenance_json(record: &ImportSourceRecord) -> Value {
    json!({
        "id": record.id,
        "pageId": record.page_id,
        "attachmentId": record.attachment_id,
        "sourceKind": record.source_kind,
        "originalName": record.original_name,
        "byteSize": record.byte_size,
        "checksum": record.checksum,
        "mimeType": record.mime_type,
        "createdAt": record.created_at,
    })
}

fn page_json(page: &Page) -> Value {
    serde_json::to_value(page).unwrap_or(Value::Null)
}

fn warnings_json(warnings: &[super::models::IngestWarning]) -> Value {
    Value::Array(
        warnings
            .iter()
            .map(|warning| json!({"code": warning.code, "message": warning.message}))
            .collect(),
    )
}

fn failure_response(failure: &super::models::IngestFailure) -> Response {
    json_error_with_code(
        StatusCode::from_u16(failure.status).unwrap_or(StatusCode::BAD_REQUEST),
        &failure.message,
        failure.reason.import_error_code(),
    )
}

fn deps_for(state: &AppState) -> IngestDependencies {
    IngestDependencies::new(state.parser_pool.clone())
}

fn ingest_input(
    file: &MultipartFile,
    options: &ResolvedImportOptions,
    parent_id: Option<String>,
    icon: Option<NoteIcon>,
    color: Option<NoteColor>,
) -> IngestFileInput {
    IngestFileInput {
        source_kind: "file".to_string(),
        bytes: file.bytes.clone(),
        reported_type: file.content_type.clone(),
        original_name: file.file_name.clone(),
        title: options.title.clone(),
        parent_id,
        create_page: options.intent != Some(ImportIntent::Attach),
        intent: options.intent,
        target_type: options.target_type,
        icon,
        color,
        content: options.content.clone(),
        attach_to_page: options.attach_to_page.clone(),
        apply_routing_defaults: true,
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Documentation-only multipart schema for `POST /api/import`, matching Bun's
/// `MULTIPART_IMPORT_REQUEST_BODY` exactly (`src/server/openapi/index.ts:59-…`).
/// The handler reads the real multipart body; this type only feeds utoipa.
struct ImportMultipartForm;
impl utoipa::PartialSchema for ImportMultipartForm {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        crate::features::pages::routes::schema_from(json!({
            "type": "object",
            "properties": {
                "file": {
                    "type": "string",
                    "format": "binary",
                    "description": "The file to upload."
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 200,
                    "description": "Optional page title; defaults to the file name."
                },
                "parentId": {
                    "type": ["string", "null"],
                    "format": "uuid",
                    "description": "Optional living parent page id; omitted or null creates a root page."
                },
                "source": {
                    "type": "string",
                    "description": "Optional import source label."
                },
                "icon": {
                    "type": ["string", "null"],
                    "enum": ["note","book","star","heart","idea","question","warning","check","code","file","folder","calendar","link","photo","music","rocket"],
                    "description": "Optional per-page icon for a converted page."
                },
                "color": {
                    "type": ["string", "null"],
                    "enum": ["gray","red","pink","grape","violet","blue","cyan","teal","green","lime","yellow","orange"],
                    "description": "Optional per-page Mantine colour token for a converted page."
                }
            },
            "required": ["file"]
        }))
    }
}
impl utoipa::ToSchema for ImportMultipartForm {}

/// `POST /api/import` (ai-safe, `postApiImport`): full ingest of one file.
#[utoipa::path(
    post,
    path = "/api/import",
    operation_id = "postApiImport",
    tags = ["ai-safe"],
    summary = "Import a file into a page",
    description = "Runs the one shared ingest pipeline: page, attachment and provenance in one transaction.",
    request_body(content = inline(ImportMultipartForm), content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Imported page and attachment"),
        (status = 415, description = "Unsupported file"),
    )
)]
pub(crate) async fn import_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let form = match read_multipart_with_limit(
        req,
        config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
        MultipartPolicy::RequireMultipart,
    )
    .await
    {
        Ok(form) => form,
        Err(MultipartReadError::TooLarge) => {
            return json_error_with_code(
                StatusCode::PAYLOAD_TOO_LARGE,
                "That file is too large",
                "too_large",
            )
        }
        Err(MultipartReadError::WrongMediaType) => {
            return json_error_with_code(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "This endpoint accepts a multipart file upload.",
                "wrong_media_type",
            )
        }
        Err(MultipartReadError::Malformed) => return internal_error_response(),
    };

    let Some(file) = form.last_file("file") else {
        return json_error_with_code(StatusCode::BAD_REQUEST, "No file was provided.", "no_file");
    };
    let fields = match validate_import_fields(&form, FieldValuePolicy::Last) {
        Ok(fields) => fields,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };
    let items = match parse_items(fields.items.as_deref()) {
        Ok(items) => items,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };
    let options = resolve_options(&fields, items.first());

    if let Err((message, code)) =
        parse_source(fields.source.as_deref().unwrap_or(DEFAULT_SOURCE_TEXT))
    {
        return json_error_with_code(StatusCode::BAD_REQUEST, &message, code);
    }

    let input = ingest_input(
        file,
        &options,
        fields.parent_id.clone(),
        fields.icon,
        fields.color,
    );
    let deps = deps_for(&state);
    let committed = match pipeline::ingest_file(&state.db, input, &deps).await {
        Ok(committed) => committed,
        Err(CommitError::Refused(failure)) => return failure_response(&failure),
        Err(CommitError::Validation(message)) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
        Err(CommitError::Internal(_)) => {
            return json_error_with_code(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The import could not be completed.",
                "internal",
            )
        }
    };

    // An `attach` import legitimately creates no page; only an explicit
    // page-creating intent treats a missing page id as an internal failure.
    if committed.page_id.is_none()
        && matches!(options.intent, Some(ImportIntent::Convert) | Some(ImportIntent::FileNote))
    {
        return json_error_with_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The import did not create a page.",
            "internal",
        );
    }

    // Readback is diagnostic: the commit already succeeded, so a miss here
    // must not turn a successful import into a 500 that invites a duplicate.
    let page = match &committed.page_id {
        Some(id) => crate::features::pages::service::get_page(&state.db, id)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let attachment = attachments_service::get_living(&state.db, &committed.attachment_id)
        .await
        .ok()
        .flatten();
    let provenance = match &committed.page_id {
        Some(id) => attachments_service::get_import_source_by_page(&state.db, id)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    // Diagnostics only: the commit already succeeded, so a miss is logged and
    // the ids are still answered (Bun's `import_readback_incomplete`).
    if attachment.is_none()
        || (committed.page_id.is_some() && (page.is_none() || provenance.is_none()))
    {
        state.logger.warn(
            "Import readback incomplete after commit",
            &[
                ("event", json!("import_readback_incomplete")),
                ("pageFound", json!(page.is_some())),
                ("attachmentFound", json!(attachment.is_some())),
                ("provenanceFound", json!(provenance.is_some())),
            ],
        );
    }

    let page_value = match (&page, &committed.page_id) {
        (Some(page), _) => page_json(page),
        (None, Some(id)) => json!({"id": id}),
        (None, None) => Value::Null,
    };
    let attachment_value = match &attachment {
        Some(record) => attachment_json(record),
        None => json!({
            "id": committed.attachment_id,
            "mimeType": committed.mime_type,
            "byteSize": committed.byte_size,
        }),
    };
    let provenance_value = match (&provenance, &committed.page_id) {
        (Some(record), _) => provenance_json(record),
        (None, Some(id)) => json!({
            "pageId": id,
            "attachmentId": committed.attachment_id,
            "sourceKind": "file",
            "originalName": file.file_name,
        }),
        (None, None) => Value::Null,
    };

    (
        StatusCode::CREATED,
        Json(json!({
            "page": page_value,
            "attachment": attachment_value,
            "provenance": provenance_value,
            "warnings": warnings_json(&committed.warnings),
        })),
    )
        .into_response()
}

/// `POST /api/import/preview` (undocumented): runs the real detection and
/// conversion stage without opening the database, then holds the prepared
/// descriptors in the process-local store.
fn preview_page_json(prepared: &PreparedImport) -> Value {
    let mut page = serde_json::Map::new();
    page.insert(
        "title".to_string(),
        json!(prepared
            .page
            .as_ref()
            .map(|page| page.title.clone())
            .unwrap_or_else(|| prepared.attachment.original_name.clone())),
    );
    page.insert(
        "pageType".to_string(),
        json!(prepared
            .page
            .as_ref()
            .map(|page| page.page_type.as_str())
            .unwrap_or("markdown")),
    );
    page.insert("byteSize".to_string(), json!(prepared.byte_size));
    page.insert(
        "originalName".to_string(),
        json!(prepared.attachment.original_name),
    );
    page.insert("mimeType".to_string(), json!(prepared.mime_type));
    page.insert("warnings".to_string(), warnings_json(&prepared.warnings));
    page.insert(
        "intent".to_string(),
        json!(prepared
            .intent
            .unwrap_or(if prepared.page.is_none() {
                ImportIntent::Attach
            } else {
                ImportIntent::Convert
            })
            .as_str()),
    );
    page.insert(
        "targetType".to_string(),
        match &prepared.page {
            Some(page) => json!(page.page_type.as_str()),
            None => Value::Null,
        },
    );
    if let Some(detected) = &prepared.detected_format {
        page.insert("detectedFormat".to_string(), json!(detected));
    }
    if let Some(markdown) = &prepared.markdown {
        if !markdown.is_empty() {
            page.insert("markdown".to_string(), json!(markdown));
        }
    }
    Value::Object(page)
}

async fn preview_import(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let form = match read_multipart_with_limit(
        req,
        config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
        MultipartPolicy::RequireMultipart,
    )
    .await
    {
        Ok(form) => form,
        Err(MultipartReadError::TooLarge) => {
            return json_error_with_code(
                StatusCode::PAYLOAD_TOO_LARGE,
                "That file is too large",
                "too_large",
            )
        }
        Err(MultipartReadError::WrongMediaType) => {
            return json_error_with_code(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "This endpoint accepts a multipart file upload.",
                "wrong_media_type",
            )
        }
        Err(MultipartReadError::Malformed) => return internal_error_response(),
    };

    let files = form.files("file");
    if files.is_empty() {
        return json_error_with_code(StatusCode::BAD_REQUEST, "No file was provided.", "no_file");
    }
    let fields = match validate_import_fields(&form, FieldValuePolicy::First) {
        Ok(fields) => fields,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };
    let items = match parse_items(fields.items.as_deref()) {
        Ok(items) => items,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };
    if let Err((message, code)) =
        parse_source(fields.source.as_deref().unwrap_or(DEFAULT_SOURCE_TEXT))
    {
        return json_error_with_code(StatusCode::BAD_REQUEST, &message, code);
    }

    let deps = deps_for(&state);
    let mut prepareds: Vec<PreparedImport> = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let options = resolve_options(&fields, items.get(index));
        let input = ingest_input(
            file,
            &options,
            fields.parent_id.clone(),
            fields.icon,
            fields.color,
        );
        match pipeline::prepare_import(&input, &deps).await {
            Ok(prepared) => prepareds.push(prepared),
            Err(failure) => return failure_response(&failure),
        }
    }

    let pages_value: Vec<Value> = prepareds.iter().map(preview_page_json).collect();
    let Some(preview_id) = state.preview_store.store(prepareds) else {
        return json_error_with_code(
            StatusCode::BAD_REQUEST,
            &format!(
                "A preview may contain at most {} files.",
                config::IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW
            ),
            "invalid_field",
        );
    };
    (
        StatusCode::OK,
        Json(json!({
            "previewId": preview_id,
            "pages": pages_value,
        })),
    )
        .into_response()
}

/// `DELETE /api/import/preview/{id}` (undocumented): releases a cancelled
/// preview. Idempotent; unknown ids are a successful no-op.
async fn discard_preview(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let _ = state.preview_store.discard(&id);
    Json(json!({"ok": true})).into_response()
}

/// `POST /api/import/confirm` (undocumented): consumes a preview and commits
/// every prepared item in ONE transaction.
async fn confirm_import(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let read = match read_json_with_limit(req, config::MAX_PAGE_JSON_BODY_BYTES).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let body = match read.as_object() {
        Some(object) => object,
        None => {
            return json_error_with_code(
                StatusCode::BAD_REQUEST,
                &format!(
                    "Invalid input: expected object, received {}",
                    received(Some(&read))
                ),
                "invalid_field",
            )
        }
    };

    // ConfirmImportSchema: previewId, parentId?, items? (declaration order).
    let preview_id = match body.get("previewId") {
        None => {
            return json_error_with_code(
                StatusCode::BAD_REQUEST,
                "Invalid input: expected string, received undefined",
                "invalid_field",
            )
        }
        Some(Value::String(text)) => {
            if !is_schema_uuid(text) {
                return json_error_with_code(
                    StatusCode::BAD_REQUEST,
                    "Invalid UUID",
                    "invalid_field",
                );
            }
            text.clone()
        }
        Some(other) => {
            return json_error_with_code(
                StatusCode::BAD_REQUEST,
                &format!(
                    "Invalid input: expected string, received {}",
                    received(Some(other))
                ),
                "invalid_field",
            )
        }
    };
    let mut parent_override: Option<Option<String>> = None;
    match body.get("parentId") {
        None => {}
        Some(Value::Null) => parent_override = Some(None),
        Some(Value::String(text)) => {
            if !is_schema_uuid(text) {
                return json_error_with_code(
                    StatusCode::BAD_REQUEST,
                    "Invalid UUID",
                    "invalid_field",
                );
            }
            parent_override = Some(Some(text.clone()));
        }
        Some(other) => {
            return json_error_with_code(
                StatusCode::BAD_REQUEST,
                &format!(
                    "Invalid input: expected string, received {}",
                    received(Some(other))
                ),
                "invalid_field",
            )
        }
    }
    let items: Vec<ImportItemFields> = match body.get("items") {
        None => Vec::new(),
        Some(Value::Array(values)) => {
            let mut parsed = Vec::with_capacity(values.len());
            for value in values {
                match parse_confirm_item(value) {
                    Ok(item) => parsed.push(item),
                    Err(message) => {
                        return json_error_with_code(
                            StatusCode::BAD_REQUEST,
                            &message,
                            "invalid_field",
                        )
                    }
                }
            }
            parsed
        }
        Some(other) => {
            return json_error_with_code(
                StatusCode::BAD_REQUEST,
                &format!(
                    "Invalid input: expected array, received {}",
                    received(Some(other))
                ),
                "invalid_field",
            )
        }
    };

    // Consumed on read: a second confirm cannot duplicate the pages.
    let Some(prepareds) = state.preview_store.take(&preview_id) else {
        return json_error_with_code(
            StatusCode::BAD_REQUEST,
            "This preview has expired. Preview the file again.",
            "invalid_field",
        );
    };

    // Revalidate the server-produced descriptor against the same page schema
    // the create route uses before the transaction opens.
    let mut renamed: Vec<PreparedImport> = Vec::with_capacity(prepareds.len());
    for (index, prepared) in prepareds.into_iter().enumerate() {
        let item = items.get(index);
        if let Some(item) = item {
            if let Some(intent) = item.intent {
                if Some(intent) != prepared.intent {
                    return json_error_with_code(
                        StatusCode::BAD_REQUEST,
                        "The import intent changed. Preview the file again.",
                        "invalid_field",
                    );
                }
            }
            if let Some(target) = item.target_type {
                if let Some(page) = &prepared.page {
                    if target != page.page_type {
                        return json_error_with_code(
                            StatusCode::BAD_REQUEST,
                            "The import target changed. Preview the file again.",
                            "invalid_field",
                        );
                    }
                }
            }
        }
        let mut next = prepared;
        if let Some(title) = item.and_then(|item| item.title.clone()) {
            if next.page.is_some() {
                if let Err(message) = check_title(&title) {
                    return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field");
                }
                if let Some(page) = next.page.as_mut() {
                    page.title = title;
                }
            }
        }
        if let Some(content) = item.and_then(|item| item.content.clone()) {
            if let Some(page) = next.page.as_mut() {
                if page.page_type == PageType::Rich {
                    if let Err(error) = parse_rich_content(&content) {
                        return json_error_with_code(
                            StatusCode::BAD_REQUEST,
                            &error,
                            "invalid_field",
                        );
                    }
                    page.content = content;
                } else {
                    return json_error_with_code(
                        StatusCode::BAD_REQUEST,
                        "Pre-converted content is only supported for Rich Note imports.",
                        "invalid_field",
                    );
                }
            }
        }
        if let Some(page) = &next.page {
            if page.page_type == PageType::Rich {
                if parse_rich_content(&page.content).is_err() {
                    return json_error_with_code(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "This file could not be converted to a Rich Note. Please try again or choose a different target type.",
                        "conversion_failed",
                    );
                }
            }
            if let Err(message) = check_title(&page.title) {
                return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field");
            }
            if let Some(parent) = &page.parent_id {
                if !is_schema_uuid(parent) {
                    return json_error_with_code(
                        StatusCode::BAD_REQUEST,
                        "Invalid UUID",
                        "invalid_field",
                    );
                }
            }
        }
        renamed.push(next);
    }

    let to_commit: Vec<PreparedImport> = match parent_override {
        None => renamed,
        Some(override_parent) => renamed
            .into_iter()
            .map(|mut prepared| {
                if let Some(page) = prepared.page.as_mut() {
                    page.parent_id = override_parent.clone();
                }
                prepared
            })
            .collect(),
    };

    let committed = match pipeline::commit_prepared_imports(&state.db, to_commit).await {
        Ok(committed) => committed,
        Err(CommitError::Refused(failure)) => return failure_response(&failure),
        Err(CommitError::Validation(message)) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
        Err(CommitError::Internal(_)) => {
            return json_error_with_code(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The import could not be completed.",
                "internal",
            )
        }
    };

    let mut pages: Vec<Value> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    for item in &committed {
        if let Some(page_id) = &item.page_id {
            if let Ok(Some(page)) = crate::features::pages::service::get_page(&state.db, page_id).await
            {
                pages.push(page_json(&page));
            }
        }
        if let Value::Array(entries) = warnings_json(&item.warnings) {
            warnings.extend(entries);
        }
    }
    (
        StatusCode::CREATED,
        Json(json!({"pages": pages, "warnings": warnings})),
    )
        .into_response()
}

/// One confirm-time item (`ImportItemFieldsSchema`).
fn parse_confirm_item(value: &Value) -> Result<ImportItemFields, String> {
    let Value::Object(object) = value else {
        return Err(format!(
            "Invalid input: expected object, received {}",
            received(Some(value))
        ));
    };
    let mut fields = ImportItemFields::default();
    if let Some(value) = object.get("title") {
        let title = expected_json_string(value)?;
        check_title(&title)?;
        fields.title = Some(title);
    }
    if let Some(value) = object.get("intent") {
        let text = expected_json_string(value)?;
        fields.intent = Some(
            ImportIntent::from_str_exact(&text)
                .ok_or_else(|| enum_error(&["convert", "attach", "file-note"]))?,
        );
    }
    if let Some(value) = object.get("targetType") {
        let text = expected_json_string(value)?;
        fields.target_type =
            Some(PageType::from_str_exact(&text).ok_or_else(page_type_enum_error)?);
    }
    if let Some(value) = object.get("targetPageId") {
        let text = expected_json_string(value)?;
        if !is_schema_uuid(&text) {
            return Err("Invalid UUID".to_string());
        }
        fields.target_page_id = Some(text);
    }
    if let Some(value) = object.get("expectedVersion") {
        fields.expected_version = Some(expected_json_int(value, 1)?);
    }
    if let Some(value) = object.get("content") {
        fields.content = Some(expected_json_string(value)?);
    }
    Ok(fields)
}

/// `POST /api/import/file-note-revision` (undocumented): replaces a File
/// Note's attachment in one transaction.
#[derive(Debug)]
struct FileNoteRevisionFields {
    page_id: String,
    expected_version: i64,
    display_name: String,
    detected_format: String,
}

fn validate_revision_fields(form: &MultipartForm) -> Result<FileNoteRevisionFields, String> {
    // FileNoteRevisionFieldsSchema: pageId, expectedVersion, displayName,
    // detectedFormat (declaration order).
    let page_id = match form.last_text("pageId") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    let expected_version = match form.last_text("expectedVersion") {
        None => return Err("Invalid input: expected number, received NaN".to_string()),
        Some(raw) => {
            let value = js_number(&raw);
            if value.is_nan() {
                return Err("Invalid input: expected number, received NaN".to_string());
            }
            if !is_integer(value) {
                return Err("Invalid input: expected int, received number".to_string());
            }
            if value <= 0.0 {
                return Err("Too small: expected number to be >0".to_string());
            }
            value as i64
        }
    };
    let display_name = match form.last_text("displayName") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    let detected_format = match form.last_text("detectedFormat") {
        None => return Err("Invalid input: expected string, received undefined".to_string()),
        Some(text) if text.is_empty() => {
            return Err("Too small: expected string to have >=1 characters".to_string())
        }
        Some(text) => text,
    };
    Ok(FileNoteRevisionFields {
        page_id,
        expected_version,
        display_name,
        detected_format,
    })
}

async fn file_note_revision(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let form = match read_multipart_with_limit(
        req,
        config::PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES as usize,
        MultipartPolicy::RequireMultipart,
    )
    .await
    {
        Ok(form) => form,
        Err(MultipartReadError::TooLarge) => {
            return json_error_with_code(
                StatusCode::PAYLOAD_TOO_LARGE,
                "That file is too large",
                "too_large",
            )
        }
        Err(MultipartReadError::WrongMediaType) => {
            return json_error_with_code(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "This endpoint accepts a multipart file upload.",
                "wrong_media_type",
            )
        }
        Err(MultipartReadError::Malformed) => return internal_error_response(),
    };
    let Some(file) = form.last_file("file") else {
        return json_error_with_code(StatusCode::BAD_REQUEST, "No file was provided.", "no_file");
    };
    let fields = match validate_revision_fields(&form) {
        Ok(fields) => fields,
        Err(message) => {
            return json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
    };

    let deps = deps_for(&state);
    let input = IngestFileInput {
        source_kind: "file".to_string(),
        bytes: file.bytes.clone(),
        reported_type: file.content_type.clone(),
        original_name: file.file_name.clone(),
        title: None,
        parent_id: None,
        create_page: false,
        intent: Some(ImportIntent::Attach),
        target_type: None,
        icon: None,
        color: None,
        content: None,
        attach_to_page: None,
        apply_routing_defaults: false,
    };
    let prepared = match pipeline::prepare_import(&input, &deps).await {
        Ok(prepared) => prepared,
        Err(failure) => return failure_response(&failure),
    };
    let prepared_mime = prepared.mime_type.clone();
    let prepared_size = prepared.byte_size;

    match pipeline::replace_file_note_attachment(
        &state.db,
        prepared,
        pipeline::FileNoteRevisionInput {
            page_id: fields.page_id,
            expected_version: fields.expected_version,
            display_name: fields.display_name,
            detected_format: fields.detected_format,
        },
    )
    .await
    {
        Ok((page, attachment_id)) => {
            let attachment = attachments_service::get_living(&state.db, &attachment_id)
                .await
                .ok()
                .flatten();
            let attachment_value = match &attachment {
                Some(record) => attachment_json(record),
                None => json!({
                    "id": attachment_id,
                    "mimeType": prepared_mime,
                    "byteSize": prepared_size,
                }),
            };
            (
                StatusCode::OK,
                Json(json!({
                    "page": page_json(&page),
                    "attachmentId": attachment_id,
                    "attachment": attachment_value,
                })),
            )
                .into_response()
        }
        Err(CommitError::Refused(failure)) => {
            // Revision refusals use their own code vocabulary
            // (not_found / version_conflict / invalid_field).
            let code = match failure.reason {
                IngestRejectionReason::VersionConflict => "version_conflict",
                IngestRejectionReason::ParentNotFound => "not_found",
                _ => "invalid_field",
            };
            json_error_with_code(
                StatusCode::from_u16(failure.status).unwrap_or(StatusCode::BAD_REQUEST),
                &failure.message,
                code,
            )
        }
        Err(CommitError::Validation(message)) => {
            json_error_with_code(StatusCode::BAD_REQUEST, &message, "invalid_field")
        }
        Err(CommitError::Internal(_)) => json_error_with_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The revision could not be completed.",
            "internal",
        ),
    }
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Wrong-method fallback: Bun has no 405, an unmatched method+path falls
/// through to `app.notFound`.
async fn method_not_found() -> Response {
    not_found_response()
}

/// The import router (`app.route('/api/import', …)`). Registered by
/// `http/router.rs`.
pub fn import_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", post(import_file).fallback(method_not_found))
        .route("/preview", post(preview_import).fallback(method_not_found))
        .route(
            "/preview/{id}",
            delete(discard_preview).fallback(method_not_found),
        )
        .route("/confirm", post(confirm_import).fallback(method_not_found))
        .route(
            "/file-note-revision",
            post(file_note_revision).fallback(method_not_found),
        )
}

// ---------------------------------------------------------------------------
// Shared helpers with the attachments slice
// ---------------------------------------------------------------------------

use crate::features::attachments::routes::{is_integer, js_number};
