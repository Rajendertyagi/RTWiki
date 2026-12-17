//! Mantine token resolution for the pre-paint bootstrap
//! (`css-variables.ts`, `tokens.ts`): built-in tuples, surface sets and
//! the primary-filled colour.

use super::theme::{PrimaryShade, ThemeDefinition};

fn color_tuple<'a>(
  colors: &'a Option<Vec<(String, Vec<String>)>>,
  name: &str,
) -> Option<&'a [String]> {
  colors
    .as_ref()
    .and_then(|list| list.iter().find(|(n, _)| n == name))
    .map(|(_, tuple)| tuple.as_slice())
}

/// Mantine DEFAULT_THEME tuples, copied verbatim (`tokens.ts:17-122`).
const BUILTIN_GRAY: [&str; 10] = [
  "#f8f9fa", "#f1f3f5", "#e9ecef", "#dee2e6", "#ced4da", "#adb5bd", "#868e96", "#495057",
  "#343a40", "#212529",
];
const BUILTIN_DARK: [&str; 10] = [
  "#C9C9C9", "#b8b8b8", "#828282", "#696969", "#424242", "#3b3b3b", "#2e2e2e", "#242424",
  "#1f1f1f", "#141414",
];
const BUILTIN_INDIGO: [&str; 10] = [
  "#edf2ff", "#dbe4ff", "#bac8ff", "#91a7ff", "#748ffc", "#5c7cfa", "#4c6ef5", "#4263eb",
  "#3b5bdb", "#364fc7",
];
const BUILTIN_BLUE: [&str; 10] = [
  "#e7f5ff", "#d0ebff", "#a5d8ff", "#74c0fc", "#4dabf7", "#339af0", "#228be6", "#1c7ed6",
  "#1971c2", "#1864ab",
];
/// `BUILTIN_CYAN_TUPLE` (`src/web/theme/tokens.ts:59-70`), verbatim.
const BUILTIN_CYAN: [&str; 10] = [
  "#e3fafc", "#c5f6fa", "#99e9f2", "#66d9e8", "#3bc9db", "#22b8cf", "#15aabf", "#1098ad",
  "#0c8599", "#0b7285",
];
/// `BUILTIN_TEAL_TUPLE` (`src/web/theme/tokens.ts:87-98`), verbatim.
const BUILTIN_TEAL: [&str; 10] = [
  "#e6fcf5", "#c3fae8", "#96f2d7", "#63e6be", "#38d9a9", "#20c997", "#12b886", "#0ca678",
  "#099268", "#087f5b",
];
const BUILTIN_VIOLET: [&str; 10] = [
  "#f3f0ff", "#e5dbff", "#d0bfff", "#b197fc", "#9775fa", "#845ef7", "#7950f2", "#7048e8",
  "#6741d9", "#5f3dc4",
];

fn builtin_tuple(name: &str) -> Option<&'static [&'static str]> {
  Some(match name {
    "gray" => &BUILTIN_GRAY,
    "dark" => &BUILTIN_DARK,
    "indigo" => &BUILTIN_INDIGO,
    "cyan" => &BUILTIN_CYAN,
    "blue" => &BUILTIN_BLUE,
    "teal" => &BUILTIN_TEAL,
    "violet" => &BUILTIN_VIOLET,
    _ => return None,
  })
}

fn tuple_at(tuple: &[String], index: usize) -> String {
  tuple
    .get(index)
    .or_else(|| tuple.last())
    .cloned()
    .unwrap_or_else(|| "#ffffff".to_string())
}

fn tuple_at_static(tuple: &[&str], index: usize) -> String {
  tuple
    .get(index)
    .or_else(|| tuple.last())
    .map(|s| s.to_string())
    .unwrap_or_else(|| "#ffffff".to_string())
}

/// One scheme's resolved surfaces (`ResolvedSurfaceSet`, `tokens.ts:125-136`).
struct SurfaceSet {
  canvas: String,
  chrome: String,
  rail: String,
  floating: String,
  border: String,
  text: String,
  text_muted: String,
  default_surface: String,
  disabled: String,
  disabled_border: String,
}

/// `resolveThemeSurfaces` for a parsed definition (`tokens.ts:174-217`):
/// gray/dark come from `colors` or the built-ins; the classic-indigo
/// derivation override is keyed by the (overridden) theme id.
fn resolve_theme_surfaces(def: &ThemeDefinition, theme_id: &str) -> (SurfaceSet, SurfaceSet) {
  resolve_with_tuples(def, theme_id)
}

fn resolve_with_tuples(def: &ThemeDefinition, theme_id: &str) -> (SurfaceSet, SurfaceSet) {
  let gray_custom = color_tuple(&def.colors, "gray");
  let dark_custom = color_tuple(&def.colors, "dark");
  let gray_at = |index: usize| -> String {
    match gray_custom {
      Some(tuple) => tuple_at(tuple, index),
      None => tuple_at_static(&BUILTIN_GRAY, index),
    }
  };
  let dark_at = |index: usize| -> String {
    match dark_custom {
      Some(tuple) => tuple_at(tuple, index),
      None => tuple_at_static(&BUILTIN_DARK, index),
    }
  };
  let canvas_light = def
    .canvas
    .as_ref()
    .and_then(|c| c.light.clone())
    .unwrap_or_else(|| "#ffffff".to_string());
  let canvas_dark = def
    .canvas
    .as_ref()
    .and_then(|c| c.dark.clone())
    .unwrap_or_else(|| dark_at(7));
  let mut light = SurfaceSet {
    canvas: canvas_light,
    chrome: gray_at(1),
    rail: gray_at(2),
    floating: "#ffffff".to_string(),
    border: gray_at(3),
    text: gray_at(9),
    text_muted: gray_at(6),
    default_surface: gray_at(0),
    disabled: gray_at(2),
    disabled_border: gray_at(2),
  };
  let mut dark = SurfaceSet {
    canvas: canvas_dark,
    chrome: dark_at(8),
    rail: dark_at(9),
    floating: dark_at(6),
    border: dark_at(4),
    text: dark_at(0),
    text_muted: dark_at(2),
    default_surface: dark_at(6),
    disabled: dark_at(5),
    disabled_border: dark_at(6),
  };
  if theme_id == "classic-indigo" {
    light.text_muted = gray_at(7);
    dark.text_muted = dark_at(1);
  }
  (light, dark)
}

/// `resolvePrimaryFilledHex` (`tokens.ts:238-250`).
fn resolve_primary_filled_hex(def: &ThemeDefinition, scheme: &str) -> String {
  let shade = match def.primary_shade {
    Some(PrimaryShade::One(n)) => n as usize,
    Some(PrimaryShade::PerScheme { light, dark }) => {
      if scheme == "light" {
        light as usize
      } else {
        dark as usize
      }
    }
    None => {
      if scheme == "light" {
        6
      } else {
        8
      }
    }
  };
  let accent_name = def.accent.as_ref().map(|accent| {
    if scheme == "light" {
      accent.light.clone()
    } else {
      accent.dark.clone()
    }
  });
  // Accent tuple (custom wins over built-in), else primary tuple,
  // else the blue built-in — Bun's `??` chain.
  if let Some(name) = &accent_name {
    if let Some(tuple) = color_tuple(&def.colors, name) {
      return tuple_at(tuple, shade);
    }
    if let Some(tuple) = builtin_tuple(name) {
      return tuple_at_static(tuple, shade);
    }
  }
  if let Some(tuple) = color_tuple(&def.colors, &def.primary_color) {
    return tuple_at(tuple, shade);
  }
  if let Some(tuple) = builtin_tuple(&def.primary_color) {
    return tuple_at_static(tuple, shade);
  }
  tuple_at_static(&BUILTIN_BLUE, shade)
}

/// One scheme's CSS variables (`schemeVariables`, `css-variables.ts:27-66`).
pub(super) fn scheme_variables(
  def: &ThemeDefinition,
  theme_id: &str,
  scheme: &str,
) -> Vec<(String, String)> {
  let (light, dark) = resolve_theme_surfaces(def, theme_id);
  let surfaces = if scheme == "light" { &light } else { &dark };
  let filled = resolve_primary_filled_hex(def, scheme);
  let hover = if scheme == "light" {
    "color-mix(in srgb, var(--mantine-color-text) 4%, transparent)"
  } else {
    "color-mix(in srgb, var(--mantine-color-text) 6%, transparent)"
  };
  let selected_pct = if scheme == "light" { "12%" } else { "18%" };
  let selected =
    format!("color-mix(in srgb, var(--mantine-primary-color-filled) {selected_pct}, transparent)");
  let pairs: [(&str, String); 17] = [
    ("--mantine-color-body", surfaces.canvas.clone()),
    ("--rtwiki-surface-chrome", surfaces.chrome.clone()),
    ("--rtwiki-surface-rail", surfaces.rail.clone()),
    ("--rtwiki-surface-floating", surfaces.floating.clone()),
    ("--mantine-color-default-border", surfaces.border.clone()),
    ("--mantine-color-text", surfaces.text.clone()),
    ("--mantine-color-default-color", surfaces.text.clone()),
    ("--mantine-color-bright", surfaces.text.clone()),
    ("--mantine-color-dimmed", surfaces.text_muted.clone()),
    ("--mantine-color-placeholder", surfaces.text_muted.clone()),
    (
      "--mantine-color-disabled-color",
      surfaces.text_muted.clone(),
    ),
    ("--mantine-color-default-hover", hover.to_string()),
    ("--rtwiki-surface-selected", selected),
    ("--mantine-color-default", surfaces.default_surface.clone()),
    ("--mantine-color-disabled", surfaces.disabled.clone()),
    (
      "--mantine-color-disabled-border",
      surfaces.disabled_border.clone(),
    ),
    ("--mantine-primary-color-filled", filled.clone()),
  ];
  let mut out: Vec<(String, String)> = pairs
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
  out.push(("--mantine-color-anchor".to_string(), filled));
  out
}

/// The shared (scheme-independent) variables
/// (`buildPrePaintSurfaceVariables`, `css-variables.ts:75-152`).
/// Values are the `LAYOUT`/`MOTION`/`Z_INDEX` constants from
/// `web/config/index.ts`, defined once here for the bootstrap.
pub(super) fn shared_variables() -> Vec<(String, String)> {
  let px = |n: i64| format!("{n}px");
  let pairs: Vec<(&str, String)> = vec![
    ("--rtwiki-overlay-z-index", "1000".to_string()),
    ("--rtwiki-update-banner-z-index", "200".to_string()),
    ("--rtwiki-rail-width", px(48)),
    ("--rtwiki-divider-hit-width", px(6)),
    ("--rtwiki-divider-step-width", px(20)),
    ("--rtwiki-mobile-drawer-width", px(280)),
    ("--rtwiki-status-bar-height", px(28)),
    ("--rtwiki-chrome-band-height", px(40)),
    ("--rtwiki-scrollbar-size", px(6)),
    ("--rtwiki-row-height", px(40)),
    ("--rtwiki-panel-max-height", px(320)),
    ("--rtwiki-panel-max-width", px(360)),
    ("--rtwiki-workspace-min-width", px(480)),
    ("--rtwiki-settings-nav-width", px(200)),
    ("--rtwiki-block-controls-min-height", px(140)),
    ("--rtwiki-visual-page-block-min-height", px(169)),
    ("--rtwiki-tree-row-height", px(32)),
    ("--rtwiki-tree-row-height-dense", px(26)),
    ("--rtwiki-tree-row-inner-height", px(30)),
    ("--rtwiki-tree-row-inner-height-dense", px(24)),
    ("--rtwiki-tree-subfile-row-height", px(28)),
    ("--rtwiki-tree-subfile-row-height-dense", px(22)),
    ("--rtwiki-tree-icon-outer-height", px(22)),
    ("--rtwiki-focus-ring-width", px(2)),
    ("--rtwiki-focus-ring-offset", px(-2)),
    ("--rtwiki-rail-padding-inline", px(7)),
    ("--rtwiki-status-dot-size", px(8)),
    ("--rtwiki-tab-gap", px(2)),
    ("--rtwiki-tab-drag-spacer-width", px(40)),
    ("--rtwiki-tab-max-width", px(220)),
    ("--rtwiki-tab-min-width", px(120)),
    ("--rtwiki-tab-active-inset", px(4)),
    ("--rtwiki-tab-pad-inline-start", px(12)),
    ("--rtwiki-tab-pad-inline-end", px(4)),
    ("--rtwiki-tab-separator-inset", px(8)),
    ("--rtwiki-tab-close-size", px(24)),
    ("--rtwiki-status-bar-pad-inline", "0.25em".to_string()),
    ("--rtwiki-status-bar-font-size", "0.85em".to_string()),
    ("--rtwiki-status-bar-actions-pad", "0.1em".to_string()),
    ("--rtwiki-status-bar-actions-gap", "0.1em".to_string()),
    ("--rtwiki-status-bar-breadcrumb-gap", px(2)),
    ("--rtwiki-status-bar-crumb-pad-block", px(1)),
    ("--rtwiki-status-bar-crumb-pad-inline", px(4)),
    ("--rtwiki-status-bar-action-gap", px(3)),
    ("--rtwiki-status-bar-action-height", px(22)),
    ("--rtwiki-status-bar-action-pad-inline", "0.4em".to_string()),
    (
      "--rtwiki-status-bar-action-text-font-size",
      "0.95em".to_string(),
    ),
    ("--rtwiki-status-bar-backlinks-min-width", px(240)),
    ("--rtwiki-status-bar-backlinks-max-width", px(360)),
    ("--rtwiki-status-bar-dropdown-header-margin-bottom", px(4)),
    ("--rtwiki-status-bar-backlink-item-pad-block", px(4)),
    ("--rtwiki-status-bar-backlink-item-pad-inline", px(6)),
    // `statusBarInfoMinWidth: 260` (`src/web/config/index.ts:162`).
    ("--rtwiki-status-bar-info-min-width", px(260)),
    ("--rtwiki-motion-fast", "120ms".to_string()),
    ("--rtwiki-motion-tab", "150ms".to_string()),
    ("--rtwiki-motion-tree-hover", "150ms".to_string()),
    ("--rtwiki-motion-card-hover", "150ms".to_string()),
    ("--rtwiki-z-tab-handle", "1".to_string()),
    ("--rtwiki-z-tab-close", "2".to_string()),
    ("--rtwiki-z-tab-active", "3".to_string()),
    ("--rtwiki-z-tab-drag", "100".to_string()),
    ("--rtwiki-z-selection-bar", "2".to_string()),
  ];
  // Bun's object literal repeats a few keys (status-bar crumb/action
  // pads); JS keeps the first position with the last value — the
  // values are identical, so de-duplicate keeping first position.
  let mut out: Vec<(String, String)> = Vec::with_capacity(pairs.len());
  for (name, value) in pairs {
    if !out.iter().any(|(existing, _)| existing == name) {
      out.push((name.to_string(), value));
    }
  }
  out
}
