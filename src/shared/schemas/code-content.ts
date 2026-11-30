import { z } from 'zod'

/**
 * Canonical Code Note content — the single source of truth shared by the
 * frontend editor and the server search extractor. Stored in `pages.content`
 * as the JSON serialization of this schema whenever `page_type` is `code`.
 *
 * The shape is deliberately tiny and versioned:
 *
 * - `version` is a literal so a future migration cannot silently misread a
 *   document written by a newer build.
 * - `language` is **metadata only**. It names a grammar for the picker and the
 *   read-only preview; it is never an execution instruction. An unknown id is
 *   accepted and the note stays readable/editable as plain text.
 * - `source` is preserved byte-for-byte. No trimming, no normalisation, no
 *   line-ending rewrite: a Code Note is a verbatim record of what the author
 *   typed, and a round-trip must return the exact same string.
 *
 * No byte ceiling is invented here. The plan explicitly declines to add a new
 * import/content limit, and the existing request-body ceiling already bounds
 * what can reach this schema over the API.
 */
export const CODE_CONTENT_VERSION_LATEST = 1 as const

/**
 * The sentinel language for "no grammar chosen". It is not a Shiki id and is
 * deliberately absent from `CODE_LANGUAGES`: it is a UI/state value meaning
 * "store the text, highlight nothing", so it cannot be mistaken for a grammar
 * the registry owns.
 */
export const CODE_PLAIN_TEXT_LANGUAGE = 'plaintext' as const

/**
 * `strictObject` rejects unknown keys instead of stripping them. A stored page
 * must be exactly a canonical shape — silent key loss would look like a
 * successful save while quietly dropping author data.
 */
export const CodeContentSchema = z.strictObject({
  version: z.literal(CODE_CONTENT_VERSION_LATEST),
  language: z.string(),
  source: z.string()
})

export type CodePageContent = z.infer<typeof CodeContentSchema>

/** A fresh, empty Code Note. */
export function createEmptyCodeContent(): CodePageContent {
  return {
    version: CODE_CONTENT_VERSION_LATEST,
    language: CODE_PLAIN_TEXT_LANGUAGE,
    source: ''
  }
}

/** Serializes a Code Note for storage. The source string is written verbatim. */
export function serializeCodeContent(content: CodePageContent): string {
  return JSON.stringify(content)
}

export type ParsedCodeContent =
  | { ok: true; content: CodePageContent }
  | { ok: false; error: string }

/**
 * Parses and validates a stored or submitted content string. Returns the first
 * issue's message so API/UI errors keep the existing `{ error: string }` shape.
 */
export function parseCodeContent(raw: string): ParsedCodeContent {
  let parsedJson: unknown
  try {
    parsedJson = JSON.parse(raw)
  } catch {
    return { ok: false, error: 'Code Note content must be canonical JSON.' }
  }

  const parsed = CodeContentSchema.safeParse(parsedJson)
  if (!parsed.success) {
    return {
      ok: false,
      error: parsed.error.issues[0]?.message ?? 'Code Note content is invalid.'
    }
  }
  return { ok: true, content: parsed.data }
}
