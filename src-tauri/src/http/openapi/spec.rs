//! The utoipa document definition, its metadata constants and the
//! one-time spec generation with Bun-shape normalisation.

use crate::core::config::APP_VERSION;
use crate::core::error::{CoreError, Result};
use serde_json::{Map, Value};
use utoipa::OpenApi;

/// The one tag that marks an operation safe to expose to external AI
/// tools (`AI_SAFE_TAG`, `openapi/index.ts:22`).
pub const AI_SAFE_TAG: &str = "ai-safe";

/// OpenAPI document metadata, defined once (`OPENAPI_DOCUMENTATION`,
/// `openapi/index.ts:101-109`): title, version and description are
/// byte-exact Bun values.
pub const OPENAPI_TITLE: &str = "RTWiki API";
pub const OPENAPI_VERSION: &str = APP_VERSION;
pub const OPENAPI_DESCRIPTION: &str = "RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent.";
pub const OPENAPI_SPEC_VERSION: &str = "3.1.0";

/// The utoipa document definition. `info` is pinned to Bun's
/// `OPENAPI_DOCUMENTATION` values; [`generate_spec`] re-asserts them
/// from the constants above so the served document cannot drift from
/// the single definition.
#[derive(OpenApi)]
#[openapi(
  info(
    title = "RTWiki API",
    version = "0.1.0",
    description = "RTWiki local API. Operations tagged ai-safe are exposed to external AI tools; every other operation is deliberately absent."
  ),
  paths(
    crate::features::pages::routes::list_pages,
    crate::features::pages::routes::create_page,
    crate::features::pages::routes::create_pages_batch,
    crate::features::pages::routes::batch_delete,
    crate::features::pages::routes::batch_move,
    crate::features::pages::routes::batch_restore,
    crate::features::pages::routes::get_page,
    crate::features::pages::routes::update_page,
    crate::features::pages::routes::delete_page,
    crate::features::attachments::routes::list_page_attachments,
    crate::features::pages::routes::list_diagrams,
    crate::features::pages::routes::get_diagram,
    crate::features::pages::routes::update_diagram,
    crate::features::pages::routes::convert_page,
    crate::features::pages::routes::move_page,
    crate::features::pages::routes::duplicate_page,
    crate::features::pages::routes::restore_page,
    crate::features::import::routes::import_file,
    crate::features::schedule::routes::list_entries,
    crate::features::schedule::routes::get_entry,
    crate::features::schedule::routes::list_reminders,
    crate::features::schedule::routes::get_reminder,
    crate::features::attachments::routes::upload_attachment,
    crate::features::attachments::routes::list_attachments,
    crate::features::attachments::routes::download_attachment,
    crate::features::attachments::routes::get_attachment_text,
    crate::features::attachments::routes::get_attachment_markdown,
    crate::features::settings::routes::get_server_settings,
    crate::features::settings::routes::get_desktop_settings,
    crate::features::settings::routes::get_appearance_settings,
    crate::features::settings::routes::get_ai_tools_settings,
  )
)]
struct ApiDoc;

/// Generates the OpenAPI document once (Bun caches one generation so
/// two reads are byte-identical, `app.ts:344-355`). Returns the spec
/// as a JSON value and its serialised string; the router serves the
/// string verbatim. A serialisation failure is returned, never
/// swallowed: the caller aborts startup with a clear message instead of
/// serving an empty `{}` contract.
pub fn generate_spec() -> Result<(Value, String)> {
  let mut spec = serde_json::to_value(ApiDoc::openapi()).map_err(|err| {
    CoreError::Config(format!("the OpenAPI document could not be serialised: {err}"))
  })?;
  // Re-assert the single-definition info/openapi fields.
  if let Some(obj) = spec.as_object_mut() {
    obj.insert(
      "openapi".to_string(),
      Value::String(OPENAPI_SPEC_VERSION.to_string()),
    );
    let mut info = Map::new();
    info.insert("title".to_string(), Value::String(OPENAPI_TITLE.to_string()));
    info.insert(
      "version".to_string(),
      Value::String(OPENAPI_VERSION.to_string()),
    );
    info.insert(
      "description".to_string(),
      Value::String(OPENAPI_DESCRIPTION.to_string()),
    );
    obj.insert("info".to_string(), Value::Object(info));
    // Bun emits a top-level `"components": {}` (Phase 0 capture:
    // openapi, info, components, paths); utoipa omits the empty
    // components object, so add it when absent, in Bun's position.
    if !obj.contains_key("components") {
      obj.shift_insert(2, "components".to_string(), Value::Object(Map::new()));
    }
  }
  // utoipa emits `tags: []` for untagged operations and may emit
  // `parameters: []` for parameterless ones; Bun omits both keys.
  // Drop the empty forms so "untagged"/"no parameters" is
  // represented the Bun way (derivation treats both identically).
  if let Some(paths) = spec.get_mut("paths").and_then(Value::as_object_mut) {
    for item in paths.values_mut() {
      if let Some(operations) = item.as_object_mut() {
        for operation in operations.values_mut() {
          if let Some(op) = operation.as_object_mut() {
            if op
              .get("tags")
              .and_then(Value::as_array)
              .is_some_and(|tags| tags.is_empty())
            {
              op.shift_remove("tags");
            }
            if op
              .get("parameters")
              .and_then(Value::as_array)
              .is_some_and(|params| params.is_empty())
            {
              op.shift_remove("parameters");
            }
            // utoipa renders `i64` parameters with `"format": "int64"`;
            // Bun's Zod-derived schemas never carry a format on
            // integers. Drop it so parameter schemas match the
            // capture shapes exactly.
            if let Some(params) = op.get_mut("parameters").and_then(Value::as_array_mut) {
              for param in params.iter_mut() {
                if let Some(schema) = param
                  .get_mut("schema")
                  .and_then(Value::as_object_mut)
                {
                  if schema.get("format").and_then(Value::as_str) == Some("int64") {
                    schema.shift_remove("format");
                  }
                }
              }
            }
          }
        }
      }
    }
  }
  let text = serde_json::to_string(&spec).map_err(|err| {
    CoreError::Config(format!("the OpenAPI document could not be serialised: {err}"))
  })?;
  Ok((spec, text))
}
