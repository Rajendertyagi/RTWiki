import { MAX_PAGE_JSON_BODY_BYTES } from '@rtwiki/shared/constants'
import { BatchMovePagesSchema, PageMoveSchema } from '@rtwiki/shared/schemas/page-move'
import {
  BatchCreatePagesSchema,
  BatchDeletePagesSchema,
  BatchRestorePagesSchema,
  ConvertPageSchema,
  CreatePageSchema,
  UpdateDiagramSourceSchema,
  UpdatePageSchema
} from '@rtwiki/shared/schemas/pages'
import type { Context } from 'hono'
import { Hono } from 'hono'
import { describeRoute, resolver, validator } from 'hono-openapi'
// The version conflict is raised by the repository's guarded write, and the
// service layer passes it through untranslated, so the route maps it to 409.
// `page-service.ts` re-exports `HierarchyError` for the same reason; re-exporting
// this class there would be the tidier home, but the route is the only layer that
// turns repository errors into HTTP, and one mapping beats two that can disagree.
import { toAiAttachmentSummary } from '../attachments/attachment-ai-summary.js'
import { attachmentIdsInContent } from '../attachments/attachment-references.js'
import { getAttachmentsByIds } from '../attachments/attachment-repository.js'
import type { getDb } from '../database/index.js'
import {
  extractDiagrams,
  parseDiagramIndex,
  updateDiagramSource
} from '../diagrams/diagram-extraction.js'
import type { Logger } from '../logging/index.js'
import { AI_SAFE_TAG, jsonRequestGuard, rtwikiValidationHook } from '../openapi/index.js'
import { PageVersionConflictError } from '../repositories/page-repository.js'
import * as service from '../services/page-service.js'
import { type JsonBodyResult, readJson } from '../utils/read-json.js'
import { internalErrorResponse } from '../utils/shared.js'

/**
 * Ceiling on the `q` search term. Page search is a substring match over every
 * indexed page, so an unbounded term asks for unbounded work; 200 characters is
 * far beyond any real search phrase. Rejection mirrors the body ceiling below —
 * an explicit check with a clear message — and is never a silent clamp, because
 * results for a truncated term would answer a question the user never asked.
 */
const MAX_SEARCH_QUERY_LENGTH = 200

/**
 * Pagination window. `limit` is bounded so a request cannot ask for the whole
 * table in one call, and both values must be genuine integers: `Number(x) || 50`
 * previously let a negative limit bypass the window and let an unbounded
 * positive one through. Invalid values are refused, never silently clamped —
 * a clamped answer would not be the page set the caller asked for.
 */
const DEFAULT_PAGE_LIMIT = 50
const MIN_PAGE_LIMIT = 1
const MAX_PAGE_LIMIT = 100
const MIN_PAGE_OFFSET = 0

/**
 * What the user is told when a write is rejected because the page moved on.
 * Nothing was stored, so the text they typed is still in the editor: say so, and
 * tell them to take a copy before reloading.
 */
const PAGE_VERSION_CONFLICT_MESSAGE =
  'This page was changed in another tab or window, so your changes were not saved. Copy your text, then reload the page and add it again.'

/**
 * Reads this route family's request body.
 *
 * A thin call into the shared reader rather than a private copy. The byte ceiling
 * differs from the schedule's — pages carry BlockNote JSON, which is larger than a
 * timetable entry — so it is passed in, but the media-type rule and the refusal
 * order are the shared ones and cannot drift from the other JSON routes.
 */
async function readJsonBody(c: Context): Promise<JsonBodyResult> {
  return readJson(c, MAX_PAGE_JSON_BODY_BYTES)
}

export function createPageRoutes(getDbFn: () => ReturnType<typeof getDb>, logger?: Logger): Hono {
  const routes = new Hono()

  routes.get(
    '/',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'List pages, optionally filtered by a search substring',
      description:
        'Returns a bounded page list. Pass q to search page text; limit and offset control the window.',
      parameters: [
        { in: 'query', name: 'q', required: false, schema: { type: 'string' } },
        { in: 'query', name: 'limit', required: false, schema: { type: 'integer' } },
        { in: 'query', name: 'offset', required: false, schema: { type: 'integer' } },
        { in: 'query', name: 'template', required: false, schema: { type: 'string' } },
        { in: 'query', name: 'snippet', required: false, schema: { type: 'string' } }
      ],
      responses: { 200: { description: 'Page list' }, 400: { description: 'Invalid query' } }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const search = c.req.query('q') || undefined
        if (search !== undefined && search.length > MAX_SEARCH_QUERY_LENGTH) {
          return c.json(
            {
              error: `Search text is limited to ${MAX_SEARCH_QUERY_LENGTH} characters. Shorten your search.`
            },
            400
          )
        }
        const limitRaw = c.req.query('limit')
        const offsetRaw = c.req.query('offset')
        const limit = limitRaw === undefined ? DEFAULT_PAGE_LIMIT : Number(limitRaw)
        const offset = offsetRaw === undefined ? MIN_PAGE_OFFSET : Number(offsetRaw)
        if (
          !Number.isInteger(limit) ||
          limit < MIN_PAGE_LIMIT ||
          limit > MAX_PAGE_LIMIT ||
          !Number.isInteger(offset) ||
          offset < MIN_PAGE_OFFSET
        ) {
          return c.json(
            {
              error: `Invalid pagination: limit must be an integer from ${MIN_PAGE_LIMIT} to ${MAX_PAGE_LIMIT} and offset a non-negative integer`
            },
            400
          )
        }
        // Template/snippet filters accept only the literal `true`, matching
        // the refusal style above: an unrecognised value is a caller error,
        // never a silently ignored filter that returns the wrong page set.
        const templateRaw = c.req.query('template')
        const snippetRaw = c.req.query('snippet')
        if (
          (templateRaw !== undefined && templateRaw !== 'true') ||
          (snippetRaw !== undefined && snippetRaw !== 'true')
        ) {
          return c.json({ error: "Invalid filter: template and snippet accept only 'true'" }, 400)
        }
        const result = service.listPages(db, {
          search,
          limit,
          offset,
          template: templateRaw === 'true',
          snippet: snippetRaw === 'true'
        })
        return c.json(result)
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.post(
    '/',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Create a page',
      description:
        'Creates one page of any of the four canonical types. Content is validated against that type.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(CreatePageSchema) } }
      },
      responses: { 201: { description: 'Created page' }, 400: { description: 'Invalid input' } }
    }),
    async (c) => {
      const bodyResult = await readJsonBody(c)
      // The shared reader answers every failure itself, so a non-ok result is always
      // a response to return. The private reader this replaced had a second,
      // unreachable "not handled" branch that fell through to a generic message.
      if (!bodyResult.ok) {
        return bodyResult.response
      }
      try {
        const parsed = CreatePageSchema.safeParse(bodyResult.body)
        if (!parsed.success) {
          return c.json({ error: parsed.error.issues[0]?.message ?? 'Invalid input' }, 400)
        }
        const db = getDbFn()
        const page = service.createPage(db, parsed.data)
        return c.json({ page }, 201)
      } catch (err) {
        if (err instanceof service.PageValidationError) {
          return c.json({ error: err.message }, 400)
        }
        if (err instanceof service.HierarchyError) {
          return c.json({ error: err.message }, err.status)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Atomic multi-page creation. The validator uses the shared hook so its 400
  // body matches every other JSON route, and the guard reuses readJson's media
  // type and byte ceiling. The service owns the single BEGIN IMMEDIATE.
  routes.post(
    '/batch',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Create several related pages atomically',
      description:
        'Creates multiple pages in one transaction. If any item fails validation, no page is created.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(BatchCreatePagesSchema) } }
      },
      responses: {
        201: { description: 'Created pages' },
        400: { description: 'Invalid input; nothing was created' }
      }
    }),
    jsonRequestGuard(MAX_PAGE_JSON_BODY_BYTES),
    validator('json', BatchCreatePagesSchema, rtwikiValidationHook),
    (c) => {
      const inputs = c.req.valid('json').pages
      try {
        const db = getDbFn()
        const pages = service.createPagesBatch(db, inputs)
        return c.json({ pages }, 201)
      } catch (err) {
        if (err instanceof service.PageValidationError) {
          return c.json({ error: err.message }, 400)
        }
        if (err instanceof service.HierarchyError) {
          return c.json({ error: err.message }, err.status)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Atomic batch soft delete (Trash). Registered beside `POST /batch`, before
  // any `/:id` route, so `batch-delete` can never be read as a page id. The
  // service owns the single BEGIN IMMEDIATE and the deepest-first ordering;
  // unknown or already-trashed ids are skipped, so an all-unknown batch is a
  // 200 with an empty list, not a 400. Permanent delete stays single-ID and
  // untagged.
  routes.post(
    '/batch-delete',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Move several pages to the trash',
      description:
        'Soft-deletes multiple pages in one transaction, deepest-first, so every requested living id is trashed — including a descendant whose ancestor is also in the batch. Unknown and already-trashed ids are skipped; skipped ids are those absent from trashedIds.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(BatchDeletePagesSchema) } }
      },
      responses: {
        200: { description: 'Trashed page ids ({ trashedIds, total })' },
        400: { description: 'Invalid input; nothing was trashed' }
      }
    }),
    jsonRequestGuard(MAX_PAGE_JSON_BODY_BYTES),
    validator('json', BatchDeletePagesSchema, rtwikiValidationHook),
    (c) => {
      try {
        const db = getDbFn()
        const { ids } = c.req.valid('json')
        const trashedIds = service.softDeletePages(db, ids)
        return c.json({ trashedIds, total: trashedIds.length })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Atomic batch hierarchy move (sidebar-tree Phase 9). Registered beside
  // `POST /batch-delete`, before any `/:id` route, so `batch-move` can never
  // be read as a page id. The service owns the single BEGIN IMMEDIATE, the
  // ancestor dedupe and the per-item hierarchy validation; a conflict in any
  // item rolls the whole batch back, so nothing is committed on failure.
  routes.post(
    '/batch-move',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Move several pages in the hierarchy',
      description:
        'Moves multiple pages in one transaction. A move whose page is a descendant of another moved page is dropped (the ancestor move carries its subtree). If any move fails hierarchy validation, no page is moved.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(BatchMovePagesSchema) } }
      },
      responses: {
        200: { description: 'Moved page ids ({ movedIds, total })' },
        400: { description: 'Invalid input or hierarchy conflict; nothing was moved' },
        404: { description: 'Page or parent not found; nothing was moved' }
      }
    }),
    jsonRequestGuard(MAX_PAGE_JSON_BODY_BYTES),
    validator('json', BatchMovePagesSchema, rtwikiValidationHook),
    (c) => {
      try {
        const db = getDbFn()
        const { moves } = c.req.valid('json')
        const movedIds = service.movePages(db, moves)
        return c.json({ movedIds, total: movedIds.length })
      } catch (err) {
        if (err instanceof service.HierarchyError) {
          return c.json({ error: err.message }, err.status)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Atomic batch trash restore. Registered beside `POST /batch-delete` and
  // `POST /batch-move`, before any `/:id` route, so `batch-restore` can never
  // be read as a page id. The service owns the single BEGIN IMMEDIATE and the
  // shallowest-first ordering; unknown or not-trashed ids are skipped, so an
  // all-unknown batch is a 200 with an empty list, not a 400. Like the single
  // restore it is ai-safe: restoring is reversible (the page can be trashed
  // again), unlike permanent delete, which stays single-ID and untagged.
  routes.post(
    '/batch-restore',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Restore several trashed pages',
      description:
        'Restores multiple pages from the trash in one transaction, shallowest-first, so a restored parent is living again before its restored children land under it. Unknown and not-trashed ids are skipped; skipped ids are those absent from restoredIds.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(BatchRestorePagesSchema) } }
      },
      responses: {
        200: { description: 'Restored page ids ({ restoredIds, total })' },
        400: { description: 'Invalid input; nothing was restored' },
        410: { description: 'A pre-delete snapshot has expired; nothing was restored' }
      }
    }),
    jsonRequestGuard(MAX_PAGE_JSON_BODY_BYTES),
    validator('json', BatchRestorePagesSchema, rtwikiValidationHook),
    (c) => {
      try {
        const db = getDbFn()
        const { ids } = c.req.valid('json')
        const restoredIds = service.restorePages(db, ids)
        return c.json({ restoredIds, total: restoredIds.length })
      } catch (err) {
        if (err instanceof service.RecoveryDataExpiredError) {
          return c.json({ error: err.message, code: 'recovery_data_expired' }, 410)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.get('/trash', (c) => {
    try {
      const db = getDbFn()
      const result = service.listTrashedPages(db)
      return c.json(result)
    } catch (err) {
      return internalErrorResponse(c, err, logger)
    }
  })

  routes.get(
    '/:id',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Get a page by id',
      responses: { 200: { description: 'Page' }, 404: { description: 'Not found' } }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const id = c.req.param('id')
        const page = service.getPage(db, id)
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json({ page })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  /**
   * The living attachments a page references (ADR-057), so an external AI can
   * go page → attachment id → `/text` or `/markdown` without parsing content.
   * Metadata only; a page that references nothing returns an empty list.
   */
  routes.get(
    '/:id/attachments',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'List the attachments a page references',
      description: 'Returns metadata for living attachments referenced by the page content.',
      responses: { 200: { description: 'Attachment list' }, 404: { description: 'Not found' } }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const page = service.getPage(db, c.req.param('id'))
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        const ids = attachmentIdsInContent(page.content)
        const byId = new Map(
          getAttachmentsByIds(db, ids).map((record) => [record.id, toAiAttachmentSummary(record)])
        )
        const attachments = ids.flatMap((id) => {
          const summary = byId.get(id)
          return summary ? [summary] : []
        })
        return c.json({ attachments, total: attachments.length })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  /**
   * Diagram sources on a page (ADR-057), so an external AI can read
   * Mermaid/PlantUML/Graphviz source without parsing the whole content JSON.
   * Source only: nothing is rendered or executed. Malformed stored content
   * answers 422 rather than an empty list, so corruption stays visible.
   */
  routes.get(
    '/:id/diagrams',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'List diagram sources on a page',
      description:
        'Returns diagram sources addressed by traversal index. Source only; nothing is rendered.',
      responses: {
        200: { description: 'Diagram list' },
        404: { description: 'Not found' },
        422: { description: 'Stored content is malformed' }
      }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const page = service.getPage(db, c.req.param('id'))
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        const result = extractDiagrams(page.pageType, page.content)
        if (!result.ok) {
          return c.json({ error: result.error }, 422)
        }
        return c.json({ diagrams: result.diagrams, total: result.diagrams.length })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.get(
    '/:id/diagrams/:index',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Read one diagram source by index',
      description: 'Returns the diagram at the traversal index from the list endpoint.',
      responses: {
        200: { description: 'Diagram' },
        400: { description: 'Invalid index' },
        404: { description: 'Not found' },
        422: { description: 'Stored content is malformed' }
      }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const page = service.getPage(db, c.req.param('id'))
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        const parsedIndex = parseDiagramIndex(c.req.param('index') ?? '')
        if (!parsedIndex.ok) {
          return c.json({ error: 'Diagram index must be a non-negative integer' }, 400)
        }
        const result = extractDiagrams(page.pageType, page.content)
        if (!result.ok) {
          return c.json({ error: result.error }, 422)
        }
        const diagram = result.diagrams[parsedIndex.index]
        if (!diagram) {
          return c.json({ error: 'Diagram not found' }, 404)
        }
        return c.json({ diagram })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  /**
   * Targeted diagram edit (ADR-057 Phase 4): rewrites one diagram source by
   * traversal index through the normal page-update path, so the `version`
   * CAS, revision capture and search reindex are the shared ones. `version`
   * must come from the same read that produced `index`. Source only: nothing
   * is rendered or executed. A missing page answers 404 before the index is
   * examined, so page-not-found always wins over a malformed address.
   */
  routes.patch(
    '/:id/diagrams/:index',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Update one diagram source by index',
      description:
        'Rewrites the diagram source at the traversal index from the list endpoint. The version field is the optimistic-lock token from the same read.',
      parameters: [
        { in: 'path', name: 'id', required: true, schema: { type: 'string' } },
        { in: 'path', name: 'index', required: true, schema: { type: 'integer', minimum: 0 } }
      ],
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(UpdateDiagramSourceSchema) } }
      },
      responses: {
        200: { description: 'Updated page' },
        400: { description: 'Invalid index or body' },
        404: { description: 'Not found' },
        409: { description: 'Version conflict' },
        422: { description: 'Stored content is malformed' }
      }
    }),
    jsonRequestGuard(MAX_PAGE_JSON_BODY_BYTES),
    validator('json', UpdateDiagramSourceSchema, rtwikiValidationHook),
    (c) => {
      try {
        const db = getDbFn()
        const page = service.getPage(db, c.req.param('id') ?? '')
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        const parsedIndex = parseDiagramIndex(c.req.param('index') ?? '')
        if (!parsedIndex.ok) {
          return c.json({ error: 'Diagram index must be a non-negative integer' }, 400)
        }
        const body = c.req.valid('json')
        const result = updateDiagramSource(
          page.pageType,
          page.content,
          parsedIndex.index,
          body.source,
          body.language
        )
        if (!result.ok) {
          return result.reason === 'malformed'
            ? c.json({ error: result.error }, 422)
            : c.json({ error: 'Diagram not found' }, 404)
        }
        const updated = service.updatePage(db, page.id, {
          content: result.content,
          version: body.version
        })
        if (!updated) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json({ page: updated })
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          return c.json({ error: PAGE_VERSION_CONFLICT_MESSAGE }, 409)
        }
        if (err instanceof service.PageValidationError) {
          return c.json({ error: err.message }, 400)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Living pages whose Rich Note content links to this page (exact ID-based
  // relationships from the maintained page_links index).
  routes.get('/:id/backlinks', (c) => {
    try {
      const db = getDbFn()
      const id = c.req.param('id')
      const backlinks = service.listBacklinks(db, id)
      return c.json({ backlinks })
    } catch (err) {
      return internalErrorResponse(c, err, logger)
    }
  })

  // Living pages this page links to (outgoing relationships).
  routes.get('/:id/links', (c) => {
    try {
      const db = getDbFn()
      const id = c.req.param('id')
      const links = service.listOutgoingLinks(db, id)
      return c.json({ links })
    } catch (err) {
      return internalErrorResponse(c, err, logger)
    }
  })

  // Bounded revision history. A permanently deleted page has no row and no
  // revisions, so it cannot be resurrected through this endpoint.
  routes.get('/:id/revisions', (c) => {
    try {
      const db = getDbFn()
      const id = c.req.param('id')
      const exists = db.query('SELECT 1 FROM pages WHERE id = ?').get(id)
      if (!exists) {
        return c.json({ error: 'Page not found' }, 404)
      }
      return c.json({ revisions: service.listPageRevisions(db, id) })
    } catch (err) {
      return internalErrorResponse(c, err, logger)
    }
  })

  // Undo to a specific pre-mutation snapshot. An expired or missing snapshot
  // answers 410 with a machine-readable code and changes nothing.
  routes.post('/:id/revisions/:revId/restore', (c) => {
    try {
      const db = getDbFn()
      const page = service.restorePage(db, c.req.param('id'), {
        revisionId: c.req.param('revId')
      })
      if (!page) {
        return c.json({ error: 'Page not found in trash' }, 404)
      }
      return c.json({ page })
    } catch (err) {
      if (err instanceof service.RecoveryDataExpiredError) {
        return c.json({ error: err.message, code: 'recovery_data_expired' }, 410)
      }
      return internalErrorResponse(c, err, logger)
    }
  })

  routes.patch(
    '/:id',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Update a page title or content',
      description: 'Updates an existing page. The version field is the optimistic-lock token.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(UpdatePageSchema) } }
      },
      responses: { 200: { description: 'Updated page' }, 400: { description: 'Invalid input' } }
    }),
    async (c) => {
      const bodyResult = await readJsonBody(c)
      if (!bodyResult.ok) {
        return bodyResult.response
      }

      // Page-type conversion is not supported in Phase 4A. The shared update
      // schema strips unknown keys silently, so presence is rejected here to
      // give clients an explicit, actionable error.
      if (
        bodyResult.body !== null &&
        typeof bodyResult.body === 'object' &&
        'pageType' in bodyResult.body
      ) {
        return c.json({ error: 'Page type conversion is not supported' }, 400)
      }

      // Hierarchy changes are out of scope for PATCH: moves happen only through
      // the dedicated move endpoint so cycle and sibling-order validation cannot
      // be bypassed.
      if (
        bodyResult.body !== null &&
        typeof bodyResult.body === 'object' &&
        'parentId' in bodyResult.body
      ) {
        return c.json({ error: 'Use POST /api/pages/:id/move to change page hierarchy' }, 400)
      }

      try {
        const parsed = UpdatePageSchema.safeParse(bodyResult.body)
        if (!parsed.success) {
          return c.json({ error: parsed.error.issues[0]?.message ?? 'Invalid input' }, 400)
        }
        const db = getDbFn()
        const id = c.req.param('id')
        const page = service.updatePage(db, id, parsed.data)
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json({ page })
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          return c.json({ error: PAGE_VERSION_CONFLICT_MESSAGE }, 409)
        }
        if (err instanceof service.PageValidationError) {
          return c.json({ error: err.message }, 400)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  // Explicit, version-checked type conversion. Deliberately NOT a field on
  // PATCH: a stale writer must never silently retype a page. Only the pairs in
  // the service's closed list are accepted; every other request answers 400.
  routes.post(
    '/:id/convert',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Convert a page to another type',
      description:
        'Version-checked conversion. The expectedVersion field is the optimistic-lock token. Only explicitly implemented pairs are accepted; a lossy conversion returns a warning and keeps the original in revision history.',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(ConvertPageSchema) } }
      },
      responses: {
        200: { description: 'Converted page, with an optional warning for lossy pairs' },
        400: { description: 'Invalid input or unavailable pair' },
        404: { description: 'Not found' },
        409: { description: 'Version conflict' }
      }
    }),
    async (c) => {
      const bodyResult = await readJsonBody(c)
      if (!bodyResult.ok) {
        return bodyResult.response
      }
      try {
        const parsed = ConvertPageSchema.safeParse(bodyResult.body)
        if (!parsed.success) {
          return c.json({ error: parsed.error.issues[0]?.message ?? 'Invalid input' }, 400)
        }
        const db = getDbFn()
        const result = service.convertPage(db, c.req.param('id'), parsed.data)
        if (!result) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json(result)
      } catch (err) {
        if (err instanceof PageVersionConflictError) {
          return c.json({ error: PAGE_VERSION_CONFLICT_MESSAGE }, 409)
        }
        if (err instanceof service.PageValidationError) {
          return c.json({ error: err.message }, 400)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.post(
    '/:id/move',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Move a page in the hierarchy',
      requestBody: {
        required: true,
        content: { 'application/json': { schema: resolver(PageMoveSchema) } }
      },
      responses: { 200: { description: 'Move result' }, 400: { description: 'Invalid input' } }
    }),
    async (c) => {
      const bodyResult = await readJsonBody(c)
      if (!bodyResult.ok) {
        return bodyResult.response
      }
      try {
        const parsed = PageMoveSchema.safeParse(bodyResult.body)
        if (!parsed.success) {
          return c.json({ error: parsed.error.issues[0]?.message ?? 'Invalid input' }, 400)
        }
        const db = getDbFn()
        const id = c.req.param('id')
        const result = service.movePage(db, id, parsed.data.newParentId, parsed.data.newPosition)
        return c.json(result)
      } catch (err) {
        if (err instanceof service.HierarchyError) {
          return c.json({ error: err.message }, err.status)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.post(
    '/:id/duplicate',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Duplicate a page',
      responses: { 201: { description: 'Duplicated page' }, 404: { description: 'Not found' } }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const id = c.req.param('id')
        const page = service.duplicatePage(db, id)
        if (!page) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json({ page }, 201)
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.post(
    '/:id/restore',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Restore a trashed page',
      description:
        'Returns a page from the trash, recovering its hierarchy, links and search text.',
      responses: {
        200: { description: 'Restored page' },
        404: { description: 'Not found in trash' }
      }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const id = c.req.param('id')
        // The UI's normal restore carries no revision id. Resolve the newest
        // usable pre-delete snapshot so hierarchy, links and search text come
        // back; pages trashed before migration 015 have none and keep the legacy
        // fallback inside restorePage.
        const revisionId = service.latestPreDeleteRevisionId(db, id)
        const page = service.restorePage(
          db,
          id,
          revisionId === undefined ? { requireTrashed: true } : { revisionId, requireTrashed: true }
        )
        if (!page) {
          return c.json({ error: 'Page not found in trash' }, 404)
        }
        return c.json({ page })
      } catch (err) {
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  routes.delete('/:id/permanent', (c) => {
    // Irreversible deletes always require the explicit query-parameter speed
    // bump. It is not a security boundary; it stops an accidental call.
    if (c.req.query('confirm') !== 'permanent') {
      return c.json(
        { error: 'Permanent deletion requires confirmation', code: 'confirmation_required' },
        400
      )
    }
    try {
      const db = getDbFn()
      const id = c.req.param('id')
      const deleted = service.permanentlyDeletePage(db, id)
      if (!deleted) {
        return c.json({ error: 'Page not found in trash' }, 404)
      }
      return c.json({ ok: true })
    } catch (err) {
      return internalErrorResponse(c, err, logger)
    }
  })

  routes.delete(
    '/:id',
    describeRoute({
      tags: [AI_SAFE_TAG],
      summary: 'Move a page to the trash',
      description: 'A reversible soft delete. The page and its recovery data are retained.',
      responses: { 200: { description: 'Moved to trash' }, 404: { description: 'Not found' } }
    }),
    (c) => {
      try {
        const db = getDbFn()
        const id = c.req.param('id')
        const deleted = service.softDeletePage(db, id)
        if (!deleted) {
          return c.json({ error: 'Page not found' }, 404)
        }
        return c.json({ ok: true })
      } catch (err) {
        if (err instanceof service.HierarchyError) {
          return c.json({ error: err.message }, err.status)
        }
        return internalErrorResponse(c, err, logger)
      }
    }
  )

  return routes
}
