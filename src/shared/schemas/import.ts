import { z } from 'zod'
import { CreatePageSchema, PAGE_TYPES } from './pages.js'

/**
 * Every machine-readable code an import can return.
 *
 * One tuple shared by the server (which emits these) and the client (which maps
 * them to user-facing text). Keeping it here rather than in either consumer is
 * what stops a code being added on one side and silently falling through to a
 * generic error on the other.
 */
export const ImportErrorCode = [
  'wrong_media_type',
  'too_large',
  'forbidden',
  'no_file',
  'empty',
  'unsupported_source',
  'invalid_field',
  'text_too_long',
  'unsupported_type',
  'svg_not_supported',
  'too_many_pixels',
  'extract_failed',
  'legacy_office',
  'password_protected',
  'conversion_failed',
  'parent_not_found',
  'version_conflict',
  'internal'
] as const

export type ImportErrorCode = (typeof ImportErrorCode)[number]

/** The only import source the foundation accepts. Paste and API are rejected. */
export const IMPORT_SOURCE_KINDS = ['file'] as const
export type ImportSourceKind = (typeof IMPORT_SOURCE_KINDS)[number]

/**
 * A source kind RTWiki recognises but deliberately refuses.
 *
 * Naming them explicitly (rather than letting the discriminated union emit a
 * generic `invalid_union`) is what makes the refusal report `unsupported_source`
 * instead of an unhelpful "invalid field" — the caller can tell the user that
 * this kind of import is not supported, which is the actionable answer.
 */
const UNSUPPORTED_SOURCE_KINDS = ['paste', 'api'] as const

const UnsupportedSourceSchema = z
  .object({ kind: z.enum(UNSUPPORTED_SOURCE_KINDS) })
  .check((ctx) => {
    ctx.issues.push({
      code: 'custom',
      input: ctx.value,
      message: 'This import source is not supported.',
      params: { code: 'unsupported_source' }
    })
  })

/**
 * The import source. `file` is the only accepted discriminator; `paste` and
 * `api` are recognised and refused with the `unsupported_source` code so the
 * reason is machine-readable rather than a generic union mismatch.
 */
export const ImportSourceSchema = z.discriminatedUnion('kind', [
  z.object({ kind: z.literal('file') }),
  UnsupportedSourceSchema
])

/**
 * The three import intents (Phase 2). One typed value replaces the old ambiguous
 * `createPage` boolean on the wire:
 *
 * - `convert` — create a native page from the file's content, retaining the
 *   original bytes as an attachment and writing provenance.
 * - `attach` — store the bytes as an attachment only. No page, no provenance.
 * - `file-note` — a `convert` destination with a fixed `file` target: a page
 *   that references the stored attachment. Provenance still reflects the
 *   original import event, never the (mutable) page title.
 *
 * Defined once here so the HTTP field schema, the confirm schema and the client
 * cannot disagree about the accepted values.
 */
export const IMPORT_INTENTS = ['convert', 'attach', 'file-note'] as const
export type ImportIntent = (typeof IMPORT_INTENTS)[number]

/**
 * Per-item overrides, index-aligned with the `file` parts of a multipart preview
 * or with `preview.pages` at confirm. Every field is optional: an absent item
 * falls back to the top-level value (preview) or to the prepared descriptor
 * (confirm). `title` is a page-title rename only — the original filename in
 * attachment metadata and provenance is never changed.
 *
 * `intent`/`targetType` on confirm are echoed from the preview and revalidated
 * against the prepared descriptor (defence in depth); only `title` is a true
 * override at confirm, because changing intent after preview would require
 * re-running detection and conversion.
 *
 * `content` is a client-supplied canonical page body for targets that cannot be
 * produced server-side (currently `rich`, converted from Markdown in the browser
 * with the app's BlockNote schema). The server validates it against the target
 * type's parser before committing; it never trusts it blindly.
 */
export const ImportItemFieldsSchema = z.object({
  title: CreatePageSchema.shape.title.optional(),
  intent: z.enum(IMPORT_INTENTS).optional(),
  targetType: z.enum(PAGE_TYPES).optional(),
  /** Existing page to attach to; requires `expectedVersion` (versioned save). */
  targetPageId: z.string().uuid().optional(),
  expectedVersion: z.number().int().min(1).optional(),
  /**
   * Pre-converted canonical page content. Used when the browser converts
   * Markdown to BlockNote JSON for a `rich` target; validated server-side with
   * `parseRichContent` before commit.
   */
  content: z.string().optional()
})

export type ImportItemFields = z.infer<typeof ImportItemFieldsSchema>

/**
 * One proposed page in an import preview. Deliberately carries no bytes and no
 * canonical content: the preview is a description of what *would* be created,
 * not a second copy of the document. The server keeps the prepared descriptor
 * (including bytes) in a process-local store keyed by `previewId`; the client
 * only ever sees this reduced, JSON-safe view.
 *
 * `intent`, `targetType` and `detectedFormat` are additive (Phase 2). Old
 * clients that ignore them keep working; new clients use them to render the
 * routing decision and every warning before committing.
 */
export const ImportPreviewPageSchema = z.object({
  title: z.string(),
  pageType: z.enum(PAGE_TYPES),
  byteSize: z.number().int().nonnegative(),
  originalName: z.string(),
  mimeType: z.string(),
  warnings: z.array(z.object({ code: z.string(), message: z.string() })),
  intent: z.enum(IMPORT_INTENTS).optional(),
  targetType: z.enum(PAGE_TYPES).nullable().optional(),
  detectedFormat: z.string().optional(),
  /**
   * The converted Markdown source for this preview item, when available. Exposed
   * so the browser can convert it to canonical BlockNote JSON for a `rich`
   * target before confirm. Omitted when no Markdown representation exists.
   */
  markdown: z.string().optional()
})

export type ImportPreviewPage = z.infer<typeof ImportPreviewPageSchema>

/** The response of `POST /api/import/preview`. */
export const ImportPreviewSchema = z.object({
  previewId: z.string().uuid(),
  pages: z.array(ImportPreviewPageSchema).min(1)
})

export type ImportPreview = z.infer<typeof ImportPreviewSchema>

/**
 * The body of `POST /api/import/confirm`. `parentId` is optional: when present it
 * overrides the parent captured at preview time for every prepared page; when
 * absent the preview's own value is used. `null` explicitly means "create at
 * root". The field reuses the create-page constraint so a confirm cannot place a
 * page somewhere the ordinary create route would refuse.
 *
 * `items` (Phase 2) carries per-item renames and the echoed intent/target. It is
 * additive: an old confirm with no `items` uses the preview values exactly as
 * before.
 */
export const ConfirmImportSchema = z.object({
  previewId: z.string().uuid(),
  parentId: z.string().uuid().nullable().optional(),
  items: z.array(ImportItemFieldsSchema).optional()
})

/**
 * Reads the machine-readable code from a zod failure, if one was attached.
 *
 * A `superRefine`/`check` issue carries its code under `params.code`; a plain
 * schema mismatch does not. Returning `null` for the latter lets a caller fall
 * back to `invalid_field` without guessing at issue shapes.
 */
export function importErrorCodeFromIssue(issue: z.core.$ZodIssue): ImportErrorCode | null {
  const code = (issue as { params?: { code?: unknown } }).params?.code
  return typeof code === 'string' && (ImportErrorCode as readonly string[]).includes(code)
    ? (code as ImportErrorCode)
    : null
}
