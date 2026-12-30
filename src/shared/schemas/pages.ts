import { z } from 'zod'
import {
  MAX_BATCH_DELETE_PAGES,
  MAX_BATCH_PAGES,
  MAX_BATCH_RESTORE_PAGES,
  MAX_PAGE_TITLE_LENGTH,
  MAX_TEXT_SOURCE_CHARS
} from '../constants/index.js'
import { NoteColorSchema, NoteIconSchema } from './note-identity.js'
import { VISUAL_PAGE_DIAGRAM_LANGUAGES } from './visual-page-content.js'
/**
 * The canonical page types, defined once. `CreatePageSchema`, the import preview
 * descriptor and the conversion endpoint all derive from this tuple, so a new
 * type cannot be added to one without the others (AGENTS.md §5 — one source of
 * truth).
 *
 * `mindmap` is deliberately absent: Mermaid `mindmap` diagrams are stored under
 * `diagram`, so a row with `page_type = 'mindmap'` is rejected.
 */
export const PAGE_TYPES = ['rich', 'html', 'diagram', 'markdown', 'code', 'file', 'render'] as const

export const PageTypeSchema = z.enum(PAGE_TYPES)

/**
 * The page types RTWiki writes.
 *
 * `mindmap` is not a separate page type; Mermaid's `mindmap` is offered as a
 * template inside `diagram`. See docs/adr/ADR-019-one-mermaid-page-and-block.md.
 */
export type PageType = z.infer<typeof PageTypeSchema>

/** Runtime guard for the shared page-type union, derived from {@link PAGE_TYPES}. */
export function isPageType(value: unknown): value is PageType {
  return typeof value === 'string' && (PAGE_TYPES as readonly string[]).includes(value)
}

/**
 * Canonical runtime schema for lightweight `PageSummary` records returned by
 * list, tree, and trash endpoints. Strictly omits `content` and carries
 * persisted `preview` (`pages.preview_text`).
 */
const PageSummaryBaseSchema = z.object({
  id: z.string().min(1),
  title: z.string(),
  preview: z.string(),
  pageType: PageTypeSchema,
  parentId: z.string().nullable(),
  position: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER),
  createdAt: z.string(),
  updatedAt: z.string(),
  deletedAt: z.string().nullable(),
  version: z.number().int().min(1).max(Number.MAX_SAFE_INTEGER),
  icon: NoteIconSchema.nullable().catch(null),
  color: NoteColorSchema.nullable().catch(null),
  isTemplate: z.boolean().catch(false),
  isSnippet: z.boolean().catch(false),
  backlinkCount: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER).optional()
})

export const PageSummarySchema = PageSummaryBaseSchema.strict()

export type PageSummary = z.infer<typeof PageSummarySchema>

/**
 * Canonical runtime schema for a full `PageDocument` record returned by
 * single-page reads and mutations. Extends `PageSummary` with `content`.
 */
export const PageDocumentSchema = PageSummaryBaseSchema.extend({
  content: z.string()
})

/** Backwards-compatible alias for `PageDocumentSchema`. */
export const PageSchema = PageDocumentSchema

export type PageDocument = z.infer<typeof PageDocumentSchema>
export type Page = PageDocument

/** Converts a full `PageDocument` into a `PageSummary` (strictly omitting `content`). */
export function pageDocumentToSummary(doc: PageDocument): PageSummary {
  const { content: _content, ...summary } = doc
  return summary
}

export const PageEnvelopeSchema = z.object({
  page: PageDocumentSchema
})

export const PagesResultSchema = z.object({
  pages: z.array(PageSummarySchema),
  total: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER)
})

export type PagesResult = z.infer<typeof PagesResultSchema>

export const MoveReconciliationSchema = z.object({
  page: PageDocumentSchema,
  originParentId: z.string().nullable(),
  originSiblings: z.array(
    z.object({ id: z.string(), position: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER) })
  ),
  destinationParentId: z.string().nullable(),
  destinationSiblings: z.array(
    z.object({ id: z.string(), position: z.number().int().min(0).max(Number.MAX_SAFE_INTEGER) })
  )
})

export type MoveReconciliation = z.infer<typeof MoveReconciliationSchema>

export const ConvertPageResultSchema = z.object({
  page: PageSchema,
  warning: z.string().optional(),
  conversion: z.object({
    from: z.string(),
    to: z.string(),
    lossy: z.boolean()
  })
})

export type ConvertPageResult = z.infer<typeof ConvertPageResultSchema>

export const CreatePageSchema = z.object({
  title: z.string().min(1).max(MAX_PAGE_TITLE_LENGTH),
  pageType: z.enum(PAGE_TYPES).default('rich'),
  content: z.string().default(''),
  // Optional parent: omitted/NULL creates a root page. Validated against a
  // living parent inside the creation transaction.
  parentId: z.string().uuid().nullable().optional(),
  // Per-page identity. Omitted or NULL leaves the value unset; the allowed
  // values come from the one shared allowlist, never a local literal list.
  icon: NoteIconSchema.nullable().optional(),
  color: NoteColorSchema.nullable().optional(),
  // Optional user template to copy verbatim on create (ADR-037). Validated as
  // a page id here; existence, trash state and the template flag are checked
  // inside the creation transaction, where a refusal creates no page.
  templateId: z.string().uuid().optional(),
  isTemplate: z.boolean().optional(),
  isSnippet: z.boolean().optional()
})

/**
 * Page-type conversion is not supported in Phase 4A: `pageType` is
 * deliberately absent so an update can never change a stored type. The route
 * layer additionally rejects requests that carry the field, giving clients an
 * explicit error instead of silent stripping.
 *
 * Hierarchy changes are equally out of scope for PATCH: `parentId` is absent
 * here and the route layer rejects any request that carries it — moves happen
 * only through `POST /api/pages/:id/move`.
 *
 * `version` is the writer's optimistic-lock token: the page version it last
 * read. It is REQUIRED and never defaulted. An update is applied only when the
 * stored version still equals it, so a writer that read the page earlier (a
 * second tab or window) is rejected with 409 instead of silently overwriting a
 * newer save. Omitting it must be a validation error, never a wildcard.
 */
export const UpdatePageSchema = z.object({
  title: z.string().min(1).max(MAX_PAGE_TITLE_LENGTH).optional(),
  content: z.string().optional(),
  version: z
    .number({ error: 'A page version is required: reload the page and try again' })
    .int()
    .min(1)
    .max(Number.MAX_SAFE_INTEGER),
  // NULL clears the value back to "unset"; omitted leaves it untouched. Both
  // are captured in a revision exactly like a title/content change.
  icon: NoteIconSchema.nullable().optional(),
  color: NoteColorSchema.nullable().optional(),
  // Template/snippet marking. Omitted leaves the flag untouched; both are
  // captured in a revision exactly like an icon/colour change.
  isTemplate: z.boolean().optional(),
  isSnippet: z.boolean().optional()
})

/**
 * Body of `POST /api/pages/:id/convert`.
 *
 * Conversion is deliberately NOT a field on `UpdatePageSchema`: it is a separate,
 * version-checked operation so a stale writer can never silently retype a page.
 * `expectedVersion` is the version the caller last read; the service applies the
 * change only while the stored version still matches, exactly like a PATCH.
 *
 * The allowed source/target pairs are owned by the service, not by this schema —
 * the schema only bounds the shape. No pairs are implemented in Phase 1; the
 * endpoint exists so later phases add a pair without a new route or contract.
 */
export const ConvertPageSchema = z.object({
  targetType: z.enum(PAGE_TYPES),
  expectedVersion: z.number().int().min(1).max(Number.MAX_SAFE_INTEGER)
})

export type ConvertPageInput = z.infer<typeof ConvertPageSchema>

/**
 * Payload for `POST /api/pages/batch`. Each item is validated with the very
 * same `CreatePageSchema` the single-page endpoint uses, so a batch can never
 * accept a shape the ordinary create would reject. The byte ceiling on the
 * request body is the existing page-route ceiling; the count ceiling is the
 * shared `MAX_BATCH_PAGES`, so one request cannot request unbounded write work.
 */
export const BatchCreatePagesSchema = z.object({
  pages: z.array(CreatePageSchema).min(1).max(MAX_BATCH_PAGES)
})

/**
 * Payload for `POST /api/pages/batch-delete`. The count ceiling is the shared
 * `MAX_BATCH_DELETE_PAGES`, so one request cannot ask for unbounded trash
 * work; a client with a larger selection chunks it. Unknown or already-trashed
 * ids are not a schema concern — the service skips them and reports only the
 * pages it actually trashed.
 */
export const BatchDeletePagesSchema = z.object({
  ids: z.array(z.string().uuid()).min(1).max(MAX_BATCH_DELETE_PAGES)
})

export type BatchDeletePagesInput = z.infer<typeof BatchDeletePagesSchema>

/**
 * Payload for `POST /api/pages/batch-restore`. The count ceiling is the shared
 * `MAX_BATCH_RESTORE_PAGES`, so one request cannot ask for unbounded restore
 * work; a client with a larger selection chunks it. Unknown or not-trashed
 * ids are not a schema concern — the service skips them and reports only the
 * pages it actually restored.
 */
export const BatchRestorePagesSchema = z.object({
  ids: z.array(z.string().uuid()).min(1).max(MAX_BATCH_RESTORE_PAGES)
})

export type BatchRestorePagesInput = z.infer<typeof BatchRestorePagesSchema>

export type CreatePageInput = z.infer<typeof CreatePageSchema>
export type UpdatePageInput = z.infer<typeof UpdatePageSchema>

/**
 * Body of `PATCH /api/pages/:id/diagrams/:index` (ADR-057 Phase 4).
 *
 * `version` is the optimistic-lock token from the same read that produced
 * `index`; the service applies the edit only while the stored version still
 * matches, so a stale pair is a 409 rather than a silent overwrite. `source`
 * is capped at the one shared text-source ceiling. `language` is optional:
 * omitted leaves the block's language unchanged.
 */
export const UpdateDiagramSourceSchema = z.object({
  version: z
    .number({ error: 'A page version is required: reload the page and try again' })
    .int()
    .min(1)
    .max(Number.MAX_SAFE_INTEGER),
  source: z.string().max(MAX_TEXT_SOURCE_CHARS),
  language: z.enum(VISUAL_PAGE_DIAGRAM_LANGUAGES).optional()
})

export type UpdateDiagramSourceInput = z.infer<typeof UpdateDiagramSourceSchema>
