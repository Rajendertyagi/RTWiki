import { z } from 'zod'

/**
 * Canonical File Note content — the single source of truth shared by the
 * frontend workspace and the server search extractor. Stored in `pages.content`
 * as the JSON serialization of this schema whenever `page_type` is `file`.
 *
 * A File Note does NOT duplicate the file's bytes. It holds one canonical
 * `/api/attachments/<opaque-id>` reference, which is deliberately the same
 * shape the existing attachment-reference scanner, retention sweep, history
 * snapshots, trash/restore and attachment search already recognise. The id is
 * opaque: a user filename is never used as a path.
 *
 * The shape is tiny and versioned:
 *
 * - `version` is a literal so a future migration cannot silently misread a
 *   document written by a newer build.
 * - `attachmentUrl` is the canonical reference. Its strict pattern is a subset
 *   of the scanner's loose one, so every URL this schema accepts is found by
 *   `attachmentIdsInContent()`.
 * - `displayName` is the human label, kept separate from the opaque id.
 * - `detectedFormat` is the byte-detected MIME type decided by the one ingest
 *   pipeline; it is metadata for the preview policy, never a trust signal.
 *
 * No byte ceiling is invented here. The plan explicitly declines to add a new
 * import/content limit, and the existing request-body ceiling already bounds
 * what can reach this schema over the API.
 */
export const FILE_CONTENT_VERSION_LATEST = 1 as const

/**
 * The canonical attachment URL shape. Kept here (rather than in the server's
 * reference scanner) so the writer and the reader cannot drift: the scanner's
 * loose regex accepts a superset of this, so anything written here is found.
 */
export const ATTACHMENT_URL_PATTERN = /^\/api\/attachments\/([A-Za-z0-9_-]{1,64})$/

/** Builds the one canonical reference from an opaque attachment id. */
export function attachmentUrlFor(id: string): string {
  return `/api/attachments/${id}`
}

/** Extracts the opaque id from a canonical reference, or null if it is not one. */
export function attachmentIdFromUrl(url: string): string | null {
  const match = ATTACHMENT_URL_PATTERN.exec(url)
  return match?.[1] ?? null
}

/**
 * `strictObject` rejects unknown keys instead of stripping them. A stored page
 * must be exactly a canonical shape — silent key loss would look like a
 * successful save while quietly dropping the attachment reference.
 */
export const FileContentSchema = z.strictObject({
  version: z.literal(FILE_CONTENT_VERSION_LATEST),
  attachmentUrl: z
    .string()
    .regex(ATTACHMENT_URL_PATTERN, 'A File Note must reference one canonical attachment URL.'),
  displayName: z.string().optional(),
  detectedFormat: z.string().min(1)
})

export type FilePageContent = z.infer<typeof FileContentSchema>

/** Serializes a File Note for storage. */
export function serializeFileContent(content: FilePageContent): string {
  return JSON.stringify(content)
}

export type ParsedFileContent =
  | { ok: true; content: FilePageContent }
  | { ok: false; error: string }

/**
 * Parses and validates a stored or submitted content string. Returns the first
 * issue's message so API/UI errors keep the existing `{ error: string }` shape.
 */
export function parseFileContent(raw: string): ParsedFileContent {
  let parsedJson: unknown
  try {
    parsedJson = JSON.parse(raw)
  } catch {
    return { ok: false, error: 'File Note content must be canonical JSON.' }
  }

  const parsed = FileContentSchema.safeParse(parsedJson)
  if (!parsed.success) {
    return {
      ok: false,
      error: parsed.error.issues[0]?.message ?? 'File Note content is invalid.'
    }
  }
  return { ok: true, content: parsed.data }
}
