import { z } from 'zod'

/**
 * Canonical Render Note content — the single source of truth shared by the
 * frontend editor and the server search extractor. Stored in `pages.content`
 * as the JSON serialization of this schema whenever `page_type` is `render`.
 *
 * A Render Note stores its source DIRECTLY in `source`. There is no companion
 * Code Note, no link dropdown and no second tree row (R-B). `mode` is retained
 * for documents authored before R-B (component vs imperative-script execution).
 * `enabled` is the active-content gate: own-code trust (ADR-048) makes it the
 * per-note disable switch, enabled by default for new notes. Stored values are
 * never rewritten — only new notes start enabled.
 *
 * Version history:
 * - v1: `{version, source, mode, enabled}`.
 * - v2: adds the required `language` (`jsx` | `tsx`) so the compiler knows
 *   which OXC mode to use instead of guessing. v1 documents are read as
 *   `jsx` in memory and become v2 on the next save.
 */
export const RENDER_CONTENT_VERSION_LATEST = 2 as const

export const RENDER_MODES = ['component', 'script'] as const
export type RenderMode = (typeof RENDER_MODES)[number]

export const RENDER_LANGUAGES = ['jsx', 'tsx'] as const
export type RenderLanguage = (typeof RENDER_LANGUAGES)[number]

const renderFields = {
  /** The authored source text, stored on this page itself. */
  source: z.string(),
  /** How the compiled source is run in the main app (ADR-048). */
  mode: z.enum(RENDER_MODES),
  /** Active-content gate. On by default for new notes; the badge is the visible control. */
  enabled: z.boolean()
} as const

/**
 * `strictObject` rejects unknown keys instead of stripping them. A stored page
 * must be exactly a canonical shape — silent key loss would look like a
 * successful save while quietly dropping author data.
 */
export const RenderContentV1Schema = z.strictObject({
  version: z.literal(1),
  ...renderFields
})

export const RenderContentV2Schema = z.strictObject({
  version: z.literal(RENDER_CONTENT_VERSION_LATEST),
  ...renderFields,
  /** OXC source language for the compiler and the editor grammar. */
  language: z.enum(RENDER_LANGUAGES)
})

/** Read/write validation: v1 is still accepted for existing notes. */
export const RenderContentSchema = z.union([RenderContentV1Schema, RenderContentV2Schema])

export type RenderPageContentV1 = z.infer<typeof RenderContentV1Schema>
export type RenderPageContent = z.infer<typeof RenderContentV2Schema>

/** A fresh, enabled Render Note with empty source, in JSX mode (ADR-048). */
export function createEmptyRenderContent(): RenderPageContent {
  return {
    version: RENDER_CONTENT_VERSION_LATEST,
    source: '',
    mode: 'component',
    enabled: true,
    language: 'jsx'
  }
}

/** Serializes a Render Note for storage (always the current v2 shape). */
export function serializeRenderContent(content: RenderPageContent): string {
  return JSON.stringify(content)
}

export type ParsedRenderContent =
  | { ok: true; content: RenderPageContent }
  | { ok: false; error: string }

/**
 * Parses and validates a stored or submitted content string, upgrading v1
 * documents to v2 (`language: 'jsx'`) in memory. Returns the first issue's
 * message so API/UI errors keep the existing `{ error: string }` shape.
 */
export function parseRenderContent(raw: string): ParsedRenderContent {
  let parsedJson: unknown
  try {
    parsedJson = JSON.parse(raw)
  } catch {
    return { ok: false, error: 'Render Note content must be canonical JSON.' }
  }

  const parsed = RenderContentSchema.safeParse(parsedJson)
  if (!parsed.success) {
    return {
      ok: false,
      error: parsed.error.issues[0]?.message ?? 'Render Note content is invalid.'
    }
  }
  if (parsed.data.version === 1) {
    return {
      ok: true,
      content: {
        version: RENDER_CONTENT_VERSION_LATEST,
        source: parsed.data.source,
        mode: parsed.data.mode,
        enabled: parsed.data.enabled,
        language: 'jsx'
      }
    }
  }
  return { ok: true, content: parsed.data }
}
