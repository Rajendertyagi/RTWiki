import type { ThemeOptions } from '@p10node/office-engine'

/**
 * Office-engine theme tokens mapped to RTWiki's Mantine variables (Track C4).
 *
 * The engine's `ThemeTokens` keys are camelCase (`accentHover` for
 * `--de-accent-hover`); every token below is one of the twelve owner-approved
 * mappings, so the viewer chrome follows the app theme in both colour
 * schemes instead of the engine's own defaults. Paper/code tokens stay
 * engine-owned.
 */
export function fileNoteEngineTheme(mode: 'light' | 'dark'): ThemeOptions {
  return {
    mode,
    tokens: {
      bg: 'var(--mantine-color-body)',
      chrome: 'var(--mantine-color-body)',
      border: 'var(--mantine-color-default-border)',
      text: 'var(--mantine-color-text)',
      muted: 'var(--mantine-color-dimmed)',
      accent: 'var(--mantine-primary-color-filled)',
      accentHover: 'var(--mantine-primary-color-filled-hover)',
      hover: 'var(--mantine-color-default-hover)',
      pop: 'var(--mantine-color-body)',
      ebar: 'var(--mantine-color-body)',
      radius: 'var(--mantine-radius-md)',
      font: 'var(--mantine-font-family)'
    }
  }
}
