//! Theme-definition model and strict validation (`theme-definition.ts`).

use crate::features::settings::repo::is_valid_theme_id;
use serde_json::Value;

/// The built bootstrap (`ThemeBootstrap`, `bootstrap.ts:27-36`).
pub(super) struct ThemeBootstrap {
  pub(super) script: String,
  pub(super) style: String,
}

/// A validated compact theme definition (`ParsedThemeDefinition`,
/// `theme-definition.ts:61-69`).
pub(super) struct ThemeDefinition {
  pub(super) primary_color: String,
  pub(super) primary_shade: Option<PrimaryShade>,
  pub(super) accent: Option<Accent>,
  pub(super) colors: Option<Vec<(String, Vec<String>)>>,
  pub(super) canvas: Option<Canvas>,
}

#[derive(Clone, Copy)]
pub(super) enum PrimaryShade {
  One(u32),
  PerScheme { light: u32, dark: u32 },
}

pub(super) struct Accent {
  pub(super) light: String,
  pub(super) dark: String,
}

pub(super) struct Canvas {
  pub(super) light: Option<String>,
  pub(super) dark: Option<String>,
}

fn is_hex_color(value: &str) -> bool {
  value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn shade_index(value: &Value) -> Option<u32> {
  let n = value.as_u64()?;
  // Zod `z.number().int().min(0).max(9)`: reject non-integers (as_u64
  // already excludes negatives/floats with fractions via as_f64 check).
  if value.as_f64().is_some_and(|f| f.fract() != 0.0) {
    return None;
  }
  if n <= 9 {
    Some(n as u32)
  } else {
    None
  }
}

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

fn required_string(obj: &serde_json::Map<String, Value>, key: &str) -> Result<String, String> {
  obj
    .get(key)
    .and_then(Value::as_str)
    .map(str::to_string)
    .ok_or_else(|| format!("{key} must be a string"))
}

/// `parseThemeDefinition` (`theme-definition.ts:72-87`): the strict
/// `schemaVersion: 1` loader. Any failure is an `Err` (Bun throws).
pub(super) fn parse_theme_definition(input: &Value) -> Result<ThemeDefinition, String> {
  let obj = input
    .as_object()
    .ok_or_else(|| "theme definition must be an object".to_string())?;
  reject_unknown_keys(
    obj,
    &[
      "schemaVersion",
      "id",
      "name",
      "primaryColor",
      "primaryShade",
      "accent",
      "colors",
      "canvas",
    ],
  )?;
  let version_ok = obj
    .get("schemaVersion")
    .and_then(Value::as_f64)
    .is_some_and(|v| v == 1.0);
  if !version_ok {
    return Err("schemaVersion must be 1".to_string());
  }
  let id = required_string(obj, "id")?;
  if !is_valid_theme_id(&id) {
    return Err("id must match the theme id pattern".to_string());
  }
  if required_string(obj, "name")?.is_empty() {
    return Err("name must not be empty".to_string());
  }
  let primary_color = required_string(obj, "primaryColor")?;
  if primary_color.is_empty() {
    return Err("primaryColor must not be empty".to_string());
  }
  let primary_shade = match obj.get("primaryShade") {
    None => None,
    Some(value) => {
      if let Some(one) = shade_index(value) {
        Some(PrimaryShade::One(one))
      } else {
        let shade_obj = value
          .as_object()
          .ok_or_else(|| "primaryShade must be a number or object".to_string())?;
        reject_unknown_keys(shade_obj, &["light", "dark"])?;
        let light = shade_obj
          .get("light")
          .and_then(shade_index)
          .ok_or_else(|| "primaryShade.light must be an integer 0-9".to_string())?;
        let dark = shade_obj
          .get("dark")
          .and_then(shade_index)
          .ok_or_else(|| "primaryShade.dark must be an integer 0-9".to_string())?;
        Some(PrimaryShade::PerScheme { light, dark })
      }
    }
  };
  let accent = match obj.get("accent") {
    None => None,
    Some(value) => {
      let accent_obj = value
        .as_object()
        .ok_or_else(|| "accent must be an object".to_string())?;
      reject_unknown_keys(accent_obj, &["light", "dark"])?;
      let light = required_string(accent_obj, "light")?;
      let dark = required_string(accent_obj, "dark")?;
      if light.is_empty() || dark.is_empty() {
        return Err("accent values must not be empty".to_string());
      }
      Some(Accent { light, dark })
    }
  };
  let colors = match obj.get("colors") {
    None => None,
    Some(value) => {
      let colors_obj = value
        .as_object()
        .ok_or_else(|| "colors must be an object".to_string())?;
      let mut out = Vec::with_capacity(colors_obj.len());
      for (name, tuple) in colors_obj {
        let items = tuple
          .as_array()
          .ok_or_else(|| format!("colors.{name} must be an array"))?;
        if items.len() != 10 {
          return Err(format!("colors.{name} must have exactly 10 shades"));
        }
        let mut shades = Vec::with_capacity(10);
        for item in items {
          let hex = item
            .as_str()
            .ok_or_else(|| format!("colors.{name} entries must be strings"))?;
          if !is_hex_color(hex) {
            return Err(format!("colors.{name} entries must be #rrggbb"));
          }
          shades.push(hex.to_string());
        }
        out.push((name.clone(), shades));
      }
      Some(out)
    }
  };
  let canvas = match obj.get("canvas") {
    None => None,
    Some(value) => {
      let canvas_obj = value
        .as_object()
        .ok_or_else(|| "canvas must be an object".to_string())?;
      reject_unknown_keys(canvas_obj, &["light", "dark"])?;
      let light = match canvas_obj.get("light") {
        None => None,
        Some(v) => {
          let hex = v
            .as_str()
            .ok_or_else(|| "canvas.light must be a string".to_string())?;
          if !is_hex_color(hex) {
            return Err("canvas.light must be #rrggbb".to_string());
          }
          Some(hex.to_string())
        }
      };
      let dark = match canvas_obj.get("dark") {
        None => None,
        Some(v) => {
          let hex = v
            .as_str()
            .ok_or_else(|| "canvas.dark must be a string".to_string())?;
          if !is_hex_color(hex) {
            return Err("canvas.dark must be #rrggbb".to_string());
          }
          Some(hex.to_string())
        }
      };
      Some(Canvas { light, dark })
    }
  };
  Ok(ThemeDefinition {
    primary_color,
    primary_shade,
    accent,
    colors,
    canvas,
  })
}
