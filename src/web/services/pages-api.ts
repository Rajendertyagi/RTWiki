import {
  MAX_BATCH_DELETE_PAGES,
  MAX_BATCH_MOVE_PAGES,
  MAX_BATCH_RESTORE_PAGES
} from '@rtwiki/shared/constants'
import type { CreatePageRequest, Page, UpdatePageRequest } from '@rtwiki/shared/contracts/pages'
import {
  type ConvertPageResult,
  ConvertPageResultSchema,
  type MoveReconciliation,
  MoveReconciliationSchema,
  PageEnvelopeSchema,
  type PagesResult,
  PagesResultSchema
} from '@rtwiki/shared/schemas/pages'
import { ApiError, requestJson } from './http.js'

const API_BASE = '/api'

export type { ConvertPageResult, MoveReconciliation, PagesResult }

/**
 * The page version this client last observed, per page, and the pages whose
 * write the server has already refused as stale.
 *
 * Both are module state, not a cache the caller has to remember to keep
 * correct: every `Page` this module returns flows through `observePage`, and no
 * other code path can write one. Two tabs get two independent registries, which
 * is exactly what makes the conflict detectable.
 */
const observedVersions = new Map<string, number>()
const conflictedPages = new Map<string, number>()

/**
 * A write was rejected because the stored page version had moved on. Distinct
 * from every other failure so a caller can tell "this page changed elsewhere"
 * apart from "the network is down" — the two need opposite responses.
 */
export class PageVersionConflictError extends Error {
  /** The HTTP status that produced this error, so callers can branch on it. */
  readonly status = 409

  constructor(
    readonly pageId: string,
    /** The version this client offered; the stored one had already moved on. */
    readonly offeredVersion: number,
    message: string
  ) {
    super(message)
    this.name = 'PageVersionConflictError'
  }
}

const CONFLICT_FALLBACK_MESSAGE = 'This page was changed elsewhere, so your changes were not saved.'

/**
 * Records the version a page was last seen at. A page that has already been
 * refused is never re-baselined: a background list refresh would otherwise
 * quietly teach this client the other tab's version and the next autosave would
 * overwrite it — the very last-write-wins behaviour this guard exists to stop.
 * Only a page reload, which re-reads the content too, starts over.
 */
function observePage(page: Page): void {
  if (conflictedPages.has(page.id)) return
  observedVersions.set(page.id, page.version)
}

/**
 * Re-baselines the client's observed version from a page the server returned
 * on a write that did NOT go through `updatePage` (a File Note revision, for
 * example). Without this, the next rename/autosave would offer the pre-write
 * version and be refused as stale even though this client made the change.
 */
export function observeServerPage(page: Page): void {
  observePage(page)
}

function isVersionConflict(err: unknown): err is ApiError {
  return err instanceof ApiError && (err.code === 'version_conflict' || err.status === 409)
}

function errorMessage(err: ApiError, requestFallback: string, conflictFallback: string): string {
  // ApiError falls back to `requestFallback (status)` when the server sent no message.
  const synthetic = `${requestFallback} (${err.status})`
  return err.message && err.message !== synthetic ? err.message : conflictFallback
}

/**
 * Batch size for complete-collection retrieval. Matches the API's default
 * page window so each request is a normal, cacheable list call.
 */
export const PAGE_LIST_BATCH_LIMIT = 50

/**
 * Retrieves the complete living-page collection through successive bounded
 * windows of the existing paginated list endpoint.
 *
 * Safety properties:
 * - Batches are accumulated locally and published only on full success, so a
 *   failed later batch can never replace state with a partial collection.
 * - A seen-ID set drops duplicates if rows shift across window boundaries.
 * - The offset advances by the number of rows actually received, which stays
 *   correct even when rows are created or deleted mid-pagination.
 * - The loop bound is derived from the server-reported total (plus one batch
 *   of slack for concurrent inserts), so pagination always terminates.
 */
export async function listAllPages(signal?: AbortSignal): Promise<PagesResult> {
  const collected: Page[] = []
  const seenIds = new Set<string>()
  let offset = 0
  // Covers collections up to one full batch before the first response sizes
  // the bound from the authoritative total.
  let remainingBatches = 2

  while (remainingBatches > 0) {
    remainingBatches -= 1
    const result = await listPages(signal, { limit: PAGE_LIST_BATCH_LIMIT, offset })

    for (const page of result.pages) {
      if (!seenIds.has(page.id)) {
        seenIds.add(page.id)
        collected.push(page)
      }
    }

    // A short batch is the definitive end-of-collection signal; the reported
    // total ending the loop early is the equivalent optimization.
    if (result.pages.length < PAGE_LIST_BATCH_LIMIT || collected.length >= result.total) {
      return { pages: collected, total: collected.length }
    }

    offset += result.pages.length
    // One extra batch of slack absorbs rows inserted mid-pagination.
    const outstanding = Math.max(0, result.total - collected.length)
    remainingBatches = Math.ceil(outstanding / PAGE_LIST_BATCH_LIMIT) + 1
  }

  throw new Error('Failed to load the complete page list')
}

export async function listPages(
  signal: AbortSignal | undefined,
  params?: { q?: string; limit?: number; offset?: number; template?: boolean; snippet?: boolean }
): Promise<PagesResult> {
  const query = new URLSearchParams()
  if (params?.q) query.set('q', params.q)
  if (params?.limit) query.set('limit', String(params.limit))
  if (params?.offset) query.set('offset', String(params.offset))
  if (params?.template) query.set('template', 'true')
  if (params?.snippet) query.set('snippet', 'true')
  const qs = query.toString()
  const url = `${API_BASE}/pages${qs ? `?${qs}` : ''}`
  const result = await requestJson<PagesResult>(url, {
    signal,
    schema: PagesResultSchema,
    fallbackError: 'Failed to list pages'
  })
  for (const page of result.pages) {
    observePage(page)
  }
  return result
}

export async function createPage(request: CreatePageRequest, signal?: AbortSignal): Promise<Page> {
  const data = await requestJson<{ page: Page }>(`${API_BASE}/pages`, {
    method: 'POST',
    json: request,
    signal,
    schema: PageEnvelopeSchema,
    fallbackError: 'Failed to create page'
  })
  observePage(data.page)
  return data.page
}

export interface MovePageRequest {
  newParentId: string | null
  newPosition: number
}

export async function movePage(
  id: string,
  request: MovePageRequest,
  signal?: AbortSignal
): Promise<MoveReconciliation> {
  const reconciliation = await requestJson<MoveReconciliation>(
    `${API_BASE}/pages/${encodeURIComponent(id)}/move`,
    {
      method: 'POST',
      json: request,
      signal,
      schema: MoveReconciliationSchema,
      fallbackError: 'Failed to move page'
    }
  )
  // A cross-parent move bumps the page version, so the moved page carries the
  // new baseline this client must write against.
  observePage(reconciliation.page)
  return reconciliation
}

/**
 * Persists an edit, guarded by the page version this client last read.
 *
 * The server applies the write only if that version is still current and
 * answers 409 otherwise. A 409 is handled here rather than passed on as a
 * generic failure, because the two need opposite responses:
 *
 * - The page is latched. No further write for it is attempted — not even with
 *   the newer version, which would be last-write-wins with extra steps — so a
 *   caller that retries in a loop cannot overwrite anything.
 * - The conflict is thrown as a `PageVersionConflictError` carrying the page id
 *   and the server's own wording, so the caller can tell the user what
 *   happened. Nothing about the caller's content is touched here: the pending
 *   text stays exactly where it is (in the editor, and in the autosave
 *   controller's pending snapshot) for the user to copy before reloading.
 * - Recovery is a page reload, which re-reads the content as well as the
 *   version. The latch is deliberately not cleared by a list refresh, because
 *   that would silently re-adopt the other tab's version.
 *
 * With no version observed for the page there is no baseline to write against,
 * and a read-then-write would be exactly the blind overwrite this guards
 * against, so the write is refused before any request is made.
 */
export async function updatePage(
  id: string,
  request: UpdatePageRequest,
  signal?: AbortSignal
): Promise<Page> {
  const conflictedVersion = conflictedPages.get(id)
  if (conflictedVersion !== undefined) {
    throw new PageVersionConflictError(id, conflictedVersion, CONFLICT_FALLBACK_MESSAGE)
  }

  const version = request.version ?? observedVersions.get(id)
  if (version === undefined) {
    throw new Error(
      'This page cannot be saved because its version is unknown here. Reload the page and try again.'
    )
  }

  try {
    const data = await requestJson<{ page: Page }>(`${API_BASE}/pages/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      json: { ...request, version },
      signal,
      schema: PageEnvelopeSchema,
      fallbackError: 'Failed to update page'
    })
    observePage(data.page)
    return data.page
  } catch (err) {
    if (isVersionConflict(err)) {
      conflictedPages.set(id, version)
      throw new PageVersionConflictError(
        id,
        version,
        errorMessage(err, 'Failed to update page', CONFLICT_FALLBACK_MESSAGE)
      )
    }
    throw err
  }
}

/**
 * Converts a page through the explicit, version-checked endpoint. The caller
 * supplies the version it last read; a stale writer is refused with 409 and no
 * mutation happens.
 */
export async function convertPage(
  id: string,
  targetType: string,
  expectedVersion: number,
  signal?: AbortSignal
): Promise<ConvertPageResult> {
  try {
    const data = await requestJson<ConvertPageResult>(
      `${API_BASE}/pages/${encodeURIComponent(id)}/convert`,
      {
        method: 'POST',
        json: { targetType, expectedVersion },
        signal,
        schema: ConvertPageResultSchema,
        fallbackError: 'Failed to convert page'
      }
    )
    observePage(data.page)
    return data
  } catch (err) {
    if (isVersionConflict(err)) {
      conflictedPages.set(id, expectedVersion)
      throw new PageVersionConflictError(
        id,
        expectedVersion,
        errorMessage(err, 'Failed to convert page', CONFLICT_FALLBACK_MESSAGE)
      )
    }
    throw err
  }
}

export async function duplicatePage(id: string, signal?: AbortSignal): Promise<Page> {
  const data = await requestJson<{ page: Page }>(
    `${API_BASE}/pages/${encodeURIComponent(id)}/duplicate`,
    {
      method: 'POST',
      signal,
      schema: PageEnvelopeSchema,
      fallbackError: 'Failed to duplicate page'
    }
  )
  observePage(data.page)
  return data.page
}

export async function deletePage(id: string, signal?: AbortSignal): Promise<void> {
  await requestJson<void>(`${API_BASE}/pages/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    signal,
    fallbackError: 'Failed to delete page'
  })
}

/**
 * Soft-deletes many pages through `POST /api/pages/batch-delete`, chunked at
 * the shared `MAX_BATCH_DELETE_PAGES` cap the server schema enforces.
 * Chunks run sequentially so a failure stops the batch instead of racing
 * further transactions; the merged `trashedIds` of every completed chunk is
 * returned (ids the server skipped — unknown or already trashed — are
 * simply absent; an explicitly requested descendant of another id in the
 * batch IS trashed, deepest-first server-side).
 */
export async function batchDeletePages(ids: string[], signal?: AbortSignal): Promise<string[]> {
  const trashedIds: string[] = []
  for (let start = 0; start < ids.length; start += MAX_BATCH_DELETE_PAGES) {
    const chunk = ids.slice(start, start + MAX_BATCH_DELETE_PAGES)
    const data = await requestJson<{ trashedIds: string[] }>(`${API_BASE}/pages/batch-delete`, {
      method: 'POST',
      json: { ids: chunk },
      signal,
      fallbackError: 'Failed to delete pages'
    })
    trashedIds.push(...data.trashedIds)
  }
  return trashedIds
}
export async function listTrashedPages(signal?: AbortSignal): Promise<PagesResult> {
  return requestJson(`${API_BASE}/pages/trash`, {
    signal,
    schema: PagesResultSchema,
    fallbackError: 'Failed to fetch trashed pages'
  })
}

export async function restorePage(id: string, signal?: AbortSignal): Promise<Page> {
  const data = await requestJson(`${API_BASE}/pages/${encodeURIComponent(id)}/restore`, {
    method: 'POST',
    signal,
    schema: PageEnvelopeSchema,
    fallbackError: 'Failed to restore page'
  })
  observePage(data.page)
  return data.page
}

/**
 * Restores many trashed pages through `POST /api/pages/batch-restore`,
 * chunked at the shared `MAX_BATCH_RESTORE_PAGES` cap the server schema
 * enforces. Chunks run sequentially so a failure stops the batch instead of
 * racing further transactions; the merged `restoredIds` of every completed
 * chunk is returned (ids the server skipped — unknown or not trashed — are
 * simply absent; a restored parent lands before its restored children
 * server-side, shallowest-first).
 */
export async function batchRestorePages(ids: string[], signal?: AbortSignal): Promise<string[]> {
  const restoredIds: string[] = []
  for (let start = 0; start < ids.length; start += MAX_BATCH_RESTORE_PAGES) {
    const chunk = ids.slice(start, start + MAX_BATCH_RESTORE_PAGES)
    const data = await requestJson<{ restoredIds: string[] }>(`${API_BASE}/pages/batch-restore`, {
      method: 'POST',
      json: { ids: chunk },
      signal,
      fallbackError: 'Failed to restore pages'
    })
    restoredIds.push(...data.restoredIds)
  }
  return restoredIds
}

/**
 * Moves many pages through `POST /api/pages/batch-move`, chunked at the
 * shared `MAX_BATCH_MOVE_PAGES` cap the server schema enforces. Chunks run
 * sequentially so a failure stops the batch instead of racing further
 * transactions; the merged `movedIds` of every completed chunk is returned.
 * Each chunk is atomic server-side (all-or-nothing within the chunk).
 */
export async function batchMovePages(
  moves: Array<{ id: string; newParentId: string | null; newPosition: number }>,
  signal?: AbortSignal
): Promise<string[]> {
  const movedIds: string[] = []
  for (let start = 0; start < moves.length; start += MAX_BATCH_MOVE_PAGES) {
    const chunk = moves.slice(start, start + MAX_BATCH_MOVE_PAGES)
    const data = await requestJson<{ movedIds: string[] }>(`${API_BASE}/pages/batch-move`, {
      method: 'POST',
      json: { moves: chunk },
      signal,
      fallbackError: 'Failed to move pages'
    })
    movedIds.push(...data.movedIds)
  }
  return movedIds
}
/**
 * Lists living pages whose Rich Note content links to `pageId` (exact
 * ID-based relationships from the maintained page_links index).
 */
export async function getBacklinks(
  pageId: string,
  signal?: AbortSignal
): Promise<Array<{ id: string; title: string; snippet: string | null }>> {
  const body = await requestJson<{
    backlinks: Array<{ id: string; title: string; snippet: string | null }>
  }>(`${API_BASE}/pages/${encodeURIComponent(pageId)}/backlinks`, {
    signal,
    fallbackError: 'Backlinks request failed'
  })
  return body.backlinks
}
/**
 * Lists living pages that `pageId` links to (outgoing ID-based relationships
 * from the maintained page_links index).
 */
export async function getOutgoingLinks(
  pageId: string,
  signal?: AbortSignal
): Promise<Array<{ id: string; title: string; snippet: string | null }>> {
  const body = await requestJson<{
    links: Array<{ id: string; title: string; snippet: string | null }>
  }>(`${API_BASE}/pages/${encodeURIComponent(pageId)}/links`, {
    signal,
    fallbackError: 'Outgoing links request failed'
  })
  return body.links
}
