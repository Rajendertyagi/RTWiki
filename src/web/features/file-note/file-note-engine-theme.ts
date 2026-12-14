import type { ThemeOptions } from '@p10node/office-engine'

/**
 * Office-engine theme tokens mapped to RTWiki's Mantine variables (Phase 4).
 *
 * The engine's `ThemeTokens` keys are camelCase (`accentHover` for
 * `--de-accent-hover`). Exactly the 60 chrome/surface/border/accent/input/
 * grid/src-chrome tokens from the plan's Phase 4 enumeration are mapped to
 * Mantine/RTWiki CSS variables, so the viewer chrome follows the app theme
 * in both colour schemes. The remaining 54 tokens (paper/cell rendering,
 * format badges, comments, find highlights, presenter, status dots,
 * placeholders, syntax palettes) stay engine-owned under `theme.mode` —
 * they describe document content, not app chrome. The partition is pinned
 * against the runtime `THEME_TOKENS` export in `tests/theme-coverage.test.ts`.
 *
 * Every mapped target variable is emitted by `buildPrePaintSurfaceVariables`
 * (`css-variables.ts`), defined in `customization.css`
 * (`--rtwiki-floating-shadow`), or emitted by Mantine 9.8.2's default
 * resolver — verified against the pinned packages, no substitutions needed.
 */
export function fileNoteEngineTheme(mode: 'light' | 'dark'): ThemeOptions {
  return {
    mode,
    tokens: {
      // Surfaces/overlays (17)
      bg: 'var(--mantine-color-body)',
      skeleton: 'var(--mantine-color-body)',
      chrome: 'var(--rtwiki-surface-chrome)',
      ebar: 'var(--rtwiki-surface-chrome)',
      head: 'var(--rtwiki-surface-chrome)',
      grid: 'var(--rtwiki-surface-chrome)',
      srcBg: 'var(--rtwiki-surface-chrome)',
      srcGutter: 'var(--rtwiki-surface-chrome)',
      pop: 'var(--rtwiki-surface-floating)',
      toastBg: 'var(--rtwiki-surface-floating)',
      tipBg: 'var(--rtwiki-surface-floating)',
      backdrop: 'color-mix(in srgb, var(--mantine-color-black) 45%, transparent)',
      shadow: 'var(--mantine-shadow-md)',
      popShadow: 'var(--rtwiki-floating-shadow)',
      shadowSm: 'var(--mantine-shadow-sm)',
      shadowMd: 'var(--mantine-shadow-md)',
      shadowLg: 'var(--mantine-shadow-lg)',
      // Borders/inputs/dividers (9)
      border: 'var(--mantine-color-default-border)',
      sep: 'var(--mantine-color-default-border)',
      tbSep: 'var(--mantine-color-default-border)',
      inputBorder: 'var(--mantine-color-default-border)',
      swatchBorder: 'var(--mantine-color-default-border)',
      headBorder: 'var(--mantine-color-default-border)',
      cornerBorder: 'var(--mantine-color-default-border)',
      inputBg: 'var(--mantine-color-default)',
      disabled: 'var(--mantine-color-disabled)',
      // Ink/hover/tabs (13)
      text: 'var(--mantine-color-text)',
      ink: 'var(--mantine-color-text)',
      inkStrong: 'var(--mantine-color-text)',
      toastInk: 'var(--mantine-color-text)',
      tipInk: 'var(--mantine-color-text)',
      headInk: 'var(--mantine-color-text)',
      tabInk: 'var(--mantine-color-text)',
      muted: 'var(--mantine-color-dimmed)',
      inkSoft: 'var(--mantine-color-dimmed)',
      hover: 'var(--mantine-color-default-hover)',
      tabHover: 'var(--mantine-color-default-hover)',
      hoverSolid: 'var(--mantine-color-default)',
      hoverSoft: 'var(--rtwiki-surface-selected)',
      // Accents/states (13)
      accent: 'var(--mantine-primary-color-filled)',
      freeze: 'var(--mantine-primary-color-filled)',
      on: 'var(--mantine-primary-color-filled)',
      accentHover: 'var(--mantine-primary-color-filled-hover)',
      accentInk: 'var(--mantine-primary-color-contrast)',
      onInk: 'var(--mantine-primary-color-contrast)',
      onInkStrong: 'var(--mantine-primary-color-contrast)',
      accentSoft: 'var(--mantine-primary-color-light)',
      tabOn: 'var(--mantine-primary-color-light)',
      srcSel: 'var(--mantine-primary-color-light)',
      danger: 'var(--mantine-color-red-filled)',
      dangerBorder: 'var(--mantine-color-red-outline)',
      ok: 'var(--mantine-color-green-filled)',
      // Typography/shape (8)
      font: 'var(--mantine-font-family)',
      srcFont: 'var(--mantine-font-family)',
      fontMono: 'var(--mantine-font-family-monospace)',
      fontSize: 'var(--mantine-font-size-xs)',
      radiusSm: 'var(--mantine-radius-sm)',
      radius: 'var(--mantine-radius-md)',
      radiusLg: 'var(--mantine-radius-lg)',
      radiusXl: 'var(--mantine-radius-xl)'
    }
  }
}
