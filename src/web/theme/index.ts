import {
  type CSSVariablesResolver,
  defaultCssVariablesResolver,
  type MantineTheme
} from '@mantine/core'

import { buildPrePaintSurfaceVariables } from './css-variables.js'
import type { AppTheme } from './registry.js'

export { buildPrePaintSurfaceVariables } from './css-variables.js'
export type { AppTheme } from './registry.js'
export { APP_THEMES, DEFAULT_THEME_ID, getTheme } from './registry.js'

/**
 * Builds the Mantine CSS variables resolver for one theme (ADR-054 decision 5):
 * Mantine 9's default resolver output spread-merged with the server-safe
 * pre-paint surface variables, so hydrated paint matches first paint. The
 * v8 migration shim is deliberately not used; solid v9 `light` variants are
 * intended. Memoize the returned resolver in the provider (useMemo).
 */
export function createThemeCssVariablesResolver(theme: AppTheme): CSSVariablesResolver {
  return (mantineTheme: MantineTheme) => {
    const defaults = defaultCssVariablesResolver(mantineTheme)
    const prePaint = buildPrePaintSurfaceVariables(theme)
    return {
      variables: { ...defaults.variables, ...prePaint.variables },
      light: { ...defaults.light, ...prePaint.light },
      dark: { ...defaults.dark, ...prePaint.dark }
    }
  }
}
