//! CSS assembly for the pre-paint bootstrap (`bootstrap.ts`): the
//! scheme/shared variable blocks, theme-file reading and the final
//! nonced script + style payload.

use super::theme::parse_theme_definition;
use super::theme_variables::{scheme_variables, shared_variables};
use crate::features::settings::repo::is_valid_theme_id;
use serde_json::Value;
use std::path::Path;
use std::time::SystemTime;

/// `cssBlock` (`bootstrap.ts:44-51`): rejects unsafe names/values.
fn css_block(selector: &str, variables: &[(String, String)]) -> Option<String> {
  let mut declarations: Vec<String> = Vec::with_capacity(variables.len());
  for (name, value) in variables {
    let name_ok = name.starts_with("--")
      && name[2..]
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
      && name.len() > 2;
    let value_unsafe = value
      .chars()
      .any(|c| matches!(c, '<' | '>' | '{' | '}' | ';' | '`' | '\'' | '"' | '\\'));
    if !name_ok || value_unsafe {
      return None;
    }
    declarations.push(format!("{name}:{value}"));
  }
  Some(format!("{selector}{{{}}}", declarations.join(";")))
}

fn script_string(value: &str) -> String {
  serde_json::to_string(value)
    .unwrap_or_else(|_| "\"\"".to_string())
    .replace('<', "\\u003c")
}

async fn read_theme(themes_dir: &Path, id: &str) -> Option<Value> {
  if !is_valid_theme_id(id) {
    return None;
  }
  let text = tokio::fs::read_to_string(themes_dir.join(format!("{id}.json")))
    .await
    .ok()?;
  serde_json::from_str(&text).ok()
}

/// mtime of one theme JSON file (`None` when missing or unreadable).
async fn theme_file_mtime(themes_dir: &Path, id: &str) -> Option<SystemTime> {
  tokio::fs::metadata(themes_dir.join(format!("{id}.json")))
    .await
    .ok()
    .and_then(|metadata| metadata.modified().ok())
}

/// The theme-file mtimes the bootstrap cache is keyed by: the requested
/// theme and the `default` fallback it can resolve to. An edited theme
/// file changes its mtime and therefore invalidates the cache entry.
pub(super) async fn theme_cache_mtimes(
  themes_dir: &Path,
  theme_id: &str,
) -> (Option<SystemTime>, Option<SystemTime>) {
  // `theme_id` is caller data: only stat it when it is a valid id, so a
  // crafted id can never address a path outside the themes directory.
  let theme_mtime = if is_valid_theme_id(theme_id) {
    theme_file_mtime(themes_dir, theme_id).await
  } else {
    None
  };
  (theme_mtime, theme_file_mtime(themes_dir, "default").await)
}

/// `buildThemeBootstrap` (`bootstrap.ts:63-127`), with `warn`
/// receiving `(message, error)` exactly as Bun's callback does.
pub(super) async fn build_theme_bootstrap(
  themes_dir: &Path,
  theme_id: &str,
  color_scheme: &str,
  warn: &(dyn Fn(&str, &str) + Send + Sync),
) -> Result<super::theme::ThemeBootstrap, String> {
  let mut theme_id = theme_id.to_string();
  let mut json = read_theme(themes_dir, &theme_id).await;
  if json.is_none() {
    warn(
      &format!("[RTWiki] Theme \"{theme_id}\" is missing or invalid; using default"),
      "",
    );
    theme_id = "default".to_string();
    json = read_theme(themes_dir, &theme_id).await;
  }
  let Some(json) = json else {
    return Err("[RTWiki] Default theme is missing or invalid".to_string());
  };
  let parsed = match parse_theme_definition(&json) {
    Ok(parsed) => parsed,
    Err(error) => {
      warn(
        &format!("[RTWiki] Theme \"{theme_id}\" failed validation; using default"),
        &error,
      );
      theme_id = "default".to_string();
      let fallback = read_theme(themes_dir, &theme_id)
        .await
        .ok_or_else(|| "[RTWiki] Default theme is missing or invalid".to_string())?;
      parse_theme_definition(&fallback)?
    }
  };
  let shared = css_block(":root,:host", &shared_variables());
  let light = css_block(
    ":root[data-mantine-color-scheme=\"light\"],:host([data-mantine-color-scheme=\"light\"])",
    &scheme_variables(&parsed, &theme_id, "light"),
  );
  let dark = css_block(
    ":root[data-mantine-color-scheme=\"dark\"],:host([data-mantine-color-scheme=\"dark\"])",
    &scheme_variables(&parsed, &theme_id, "dark"),
  );
  let (Some(shared), Some(light), Some(dark)) = (shared, light, dark) else {
    if theme_id == "default" {
      return Err("[RTWiki] Default theme contains an unsafe CSS value".to_string());
    }
    warn(
      &format!("[RTWiki] Theme \"{theme_id}\" contains an unsafe CSS value; using default"),
      "",
    );
    return Box::pin(build_theme_bootstrap(
      themes_dir,
      "default",
      color_scheme,
      warn,
    ))
    .await;
  };
  let scheme = script_string(color_scheme);
  let script = format!(
    "(function(){{var s={scheme};if(s==='auto'){{s=window.matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light';}}document.documentElement.dataset.mantineColorScheme=s;document.documentElement.dataset.rtwikiColorSchemeChoice={scheme};document.documentElement.dataset.rtwikiTheme={};}})()",
    script_string(&theme_id)
  );
  Ok(super::theme::ThemeBootstrap {
    script,
    style: format!("{shared}{light}{dark}"),
  })
}
