import { THEME_ID_PATTERN } from '@rtwiki/shared/constants'
import { z } from 'zod'

/**
 * Compact `schemaVersion: 1` theme loader (ADR-054 decision 8).
 *
 * A theme file is colour data only: `id`, `name`, `primaryColor`, optional
 * `primaryShade`, optional `accent` (mapped via Mantine's `virtualColor`),
 * and optional `colors.{gray,dark,<brand>}` full 10-shade tuples. Geometry
 * lives in `BASE_THEME_OVERRIDES` (mantine-base.ts), never in JSON.
 *
 * This module is deliberately free of Mantine and registry imports so the
 * server bootstrap can parse themes without pulling Mantine into its bundle.
 */

const hexColor = z.string().regex(/^#[0-9a-fA-F]{6}$/)

const colorTuple = z.tuple([
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor,
  hexColor
])

const shadeIndex = z.number().int().min(0).max(9)

export const themeDefinitionSchema = z.strictObject({
  schemaVersion: z.literal(1),
  id: z.string().regex(THEME_ID_PATTERN),
  name: z.string().min(1),
  primaryColor: z.string().min(1),
  primaryShade: z
    .union([shadeIndex, z.strictObject({ light: shadeIndex, dark: shadeIndex })])
    .optional(),
  accent: z
    .strictObject({
      light: z.string().min(1),
      dark: z.string().min(1)
    })
    .optional(),
  colors: z.record(z.string(), colorTuple).optional(),
  // Optional per-theme canvas override (ADR-056): a theme may declare its own
  // light/dark canvas instead of the universal `#ffffff` / `dark[7]`.
  canvas: z
    .strictObject({
      light: hexColor.optional(),
      dark: hexColor.optional()
    })
    .optional()
})

export type ThemeDefinition = z.infer<typeof themeDefinitionSchema>

/** A validated compact theme definition (plain data, Mantine-free). */
export interface ParsedThemeDefinition {
  id: string
  name: string
  primaryColor: string
  primaryShade?: number | { light: number; dark: number }
  accent?: { light: string; dark: string }
  colors?: Record<string, string[]>
  canvas?: { light?: string; dark?: string }
}

/** Validates a theme JSON payload. Throws with a precise message on any error. */
export function parseThemeDefinition(input: unknown): ParsedThemeDefinition {
  const definition = themeDefinitionSchema.parse(input)
  return {
    id: definition.id,
    name: definition.name,
    primaryColor: definition.primaryColor,
    ...(definition.primaryShade !== undefined ? { primaryShade: definition.primaryShade } : {}),
    ...(definition.accent !== undefined ? { accent: definition.accent } : {}),
    ...(definition.canvas !== undefined ? { canvas: definition.canvas } : {}),
    ...(definition.colors !== undefined
      ? {
          colors: Object.fromEntries(Object.entries(definition.colors).map(([k, v]) => [k, [...v]]))
        }
      : {})
  }
}
