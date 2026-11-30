import { z } from 'zod'

/**
 * Canonical JSX Note content — the single source of truth shared by the
 * frontend editor and the server search extractor. Stored in `pages.content`
 * as the JSON serialization of this schema whenever `page_type` is `render`.
 *
 * A Render Note stores its JSX source DIRECTLY in `source`. There is no
 * companion Code Note, no link dropdown and no second tree row (R-B). The
 * field name is deliberately unchanged: `source` already means authored source
 * text in the Code Note schema, and the plain-text and search extractors read
 * it as readable text. `mode` is retained for documents authored before R-B
 * (component vs imperative-script execution); new notes default to `component`
 * and the workspace no longer exposes a "Run as" selector. `enabled` is the
 * active-content gate and defaults to false for every new or imported note.
 */
export const RENDER_CONTENT_VERSION_LATEST = 1 as const

export const RENDER_MODES = ['component', 'script'] as const
export type RenderMode = (typeof RENDER_MODES)[number]

/**
 * `strictObject` rejects unknown keys instead of stripping them. A stored page
 * must be exactly a canonical shape — silent key loss would look like a
 * successful save while quietly dropping author data.
 */
export const RenderContentSchema = z.strictObject({
  version: z.literal(RENDER_CONTENT_VERSION_LATEST),
  /** The authored JSX source text, stored on this page itself. */
  source: z.string(),
  /** How the compiled source is run inside the isolated frame. */
  mode: z.enum(RENDER_MODES),
  /** Active-content gate. Off by default; the badge is the visible control. */
  enabled: z.boolean()
})

export type RenderPageContent = z.infer<typeof RenderContentSchema>

/** A fresh, disabled JSX Note with empty source. */
export function createEmptyRenderContent(): RenderPageContent {
  return {
    version: RENDER_CONTENT_VERSION_LATEST,
    source: '',
    mode: 'component',
    enabled: false
  }
}

/** Serializes a Render Note for storage. */
export function serializeRenderContent(content: RenderPageContent): string {
  return JSON.stringify(content)
}

export type ParsedRenderContent =
  | { ok: true; content: RenderPageContent }
  | { ok: false; error: string }

/**
 * Parses and validates a stored or submitted content string. Returns the first
 * issue's message so API/UI errors keep the existing `{ error: string }` shape.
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
  return { ok: true, content: parsed.data }
}
