import {
  createTheme,
  defaultVariantColorsResolver,
  type MantineColorsTuple,
  type MantineThemeOverride,
  virtualColor
} from '@mantine/core'

import { BASE_THEME_OVERRIDES } from './mantine-base.js'
import { parseThemeDefinition } from './theme-definition.js'
import { type AppTheme, resolveThemeSurfaces } from './tokens.js'

/**
 * Pure JSON -> AppTheme conversion. No filesystem or glob access, so it can be
 * used by both the Vite app (which discovers themes with import.meta.glob) and
 * the Bun tests (which read theme files with node:fs).
 *
 * Component defaults live in BASE_THEME_OVERRIDES (mantine-base.ts); this
 * factory only composes the per-theme colour data over them via Mantine's
 * official `createTheme`, `defaultVariantColorsResolver` and `virtualColor`.
 */
export function toAppTheme(json: unknown): AppTheme {
  const parsed = parseThemeDefinition(json)
  const colors: Record<string, MantineColorsTuple> = Object.fromEntries(
    Object.entries(parsed.colors ?? {}).map(([name, tuple]) => [
      name,
      tuple as unknown as MantineColorsTuple
    ])
  )
  if (parsed.accent) {
    colors[parsed.primaryColor] = virtualColor({
      name: parsed.primaryColor,
      light: parsed.accent.light,
      dark: parsed.accent.dark
    })
  }
  return {
    id: parsed.id,
    name: parsed.name,
    mantine: createTheme({
      ...BASE_THEME_OVERRIDES,
      primaryColor: parsed.primaryColor,
      ...(parsed.primaryShade !== undefined
        ? { primaryShade: parsed.primaryShade as NonNullable<MantineThemeOverride['primaryShade']> }
        : {}),
      ...(Object.keys(colors).length > 0 ? { colors } : {}),
      variantColorResolver: defaultVariantColorsResolver
    }),
    surfaces: resolveThemeSurfaces(parsed),
    definition: parsed
  }
}
