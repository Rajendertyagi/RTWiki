import {
  MAX_BATCH_DELETE_PAGES,
  MAX_BATCH_MOVE_PAGES,
  MAX_BATCH_RESTORE_PAGES
} from '@rtwiki/shared/constants'
import type {
  BatchMovePageInput,
  CreatePageRequest,
  Page,
  PageMoveInput,
  UpdatePageRequest
} from '@rtwiki/shared/contracts/pages'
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
import {
  __resetConflictRegistryForTests,
  clearTransportConflict,
  getConflictedVersion,
  isPageConflicted,
  latchTransportConflict
} from './pages-conflict-registry.js'

const API_BASE = '/api'
/** Default server page window for `GET /api/pages` (also used by window-boundary tests). */
export const PAGE_LIST_BATCH_LIMIT = 50

export type { ConvertPageResult, MoveReconciliation, PagesResult }
export { getConflictedVersion, isPageConflicted }

/** Per-page last observed versions; conflict latches are derived from the conflict registry. */
const observedVersions = new Map<string, number>()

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

/** Records the highest observed version unless the page is conflict-latched. */
function observePage(page: Page): void {
  if (isPageConflicted(page.id)) return
  observeConfirmedPage(page)
}

/**
 * Monotonically records a confirmed server version even while another editor
 * holds a conflict on the same page, without clearing any editor conflict.
 */
export function observeConfirmedPage(page: Page): void {
  const prev = observedVersions.get(page.id)
  if (prev === undefined || page.version > prev) {
    observedVersions.set(page.id, page.version)
  }
}

/** Re-baselines observed version from a non-updatePage server write. */
export function observeServerPage(page: Page): void {
  observePage(page)
}

/** Latches a page as conflicted from an external version-checked write (e.g. File Note 409). */
export function latchPageConflict(id: string, offeredVersion: number): void {
  latchTransportConflict(id, offeredVersion)
}

/**
 * Updates `observedVersions` from a confirmed server page and clears any
 * transport-only latch without clearing editor-scoped conflicts.
 */
export function clearPageConflict(id: string, confirmedPage?: Page): void {
  if (confirmedPage !== undefined) {
    observeConfirmedPage(confirmedPage)
  }
  clearTransportConflict(id)
}

/** Clears module-level observed page versions and transport conflict latches (e.g. on DB restore). */
export function resetObservedPageVersions(): void {
  observedVersions.clear()
  __resetConflictRegistryForTests()
}

/** @internal Test helper to reset module version/conflict state between test cases. */
export function __resetPageVersionsForTests(): void {
  resetObservedPageVersions()
}

/** Fetches the latest authoritative page snapshot from the server. */
export async function getPage(id: string, signal?: AbortSignal): Promise<Page> {
  const data = await requestJson<{ page: Page }>(`${API_BASE}/pages/${encodeURIComponent(id)}`, {
    signal,
    schema: PageEnvelopeSchema,
    fallbackError: 'Failed to load page'
  })
  observePage(data.page)
  return data.page
}

function isVersionConflict(err: unknown): err is ApiError {
  return err instanceof ApiError && (err.code === 'version_conflict' || err.status === 409)
}

function errorMessage(err: ApiError, requestFallback: string, conflictFallback: string): string {
  // ApiError falls back to `requestFallback (status)` when the server sent no message.
  const synthetic = `${requestFallback} (${err.status})`
  return err.message && err.message !== synthetic ? err.message : conflictFallback
}

/** Retrieves the complete living-page tree as lightweight `PageSummary` rows in one call. */
export async function listTreePages(signal?: AbortSignal): Promise<PagesResult> {
  return requestJson<PagesResult>(`${API_BASE}/pages/tree`, {
    signal,
    schema: PagesResultSchema,
    fallbackError: 'Failed to list pages'
  })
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
  return requestJson<PagesResult>(url, {
    signal,
    schema: PagesResultSchema,
    fallbackError: 'Failed to list pages'
  })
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

export type MovePageRequest = PageMoveInput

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

/** Persists an edit guarded by the expected version; latches and throws on 409. */
export async function updatePage(
  id: string,
  request: UpdatePageRequest,
  signal?: AbortSignal
): Promise<Page> {
  const conflictedVersion = getConflictedVersion(id)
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
      latchTransportConflict(id, version)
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
  const conflictedVersion = getConflictedVersion(id)
  if (conflictedVersion !== undefined) {
    throw new PageVersionConflictError(id, conflictedVersion, CONFLICT_FALLBACK_MESSAGE)
  }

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
      latchTransportConflict(id, expectedVersion)
      throw new PageVersionConflictError(
        id,
        expectedVersion,
        errorMessage(err, 'Failed to convert page', CONFLICT_FALLBACK_MESSAGE)
      )
    }
    throw err
  }
}

/**
 * Explicit version-checked resolution PATCH for a latched page. Keeps the latch
 * intact if the request fails (including a second 409) and updates
 * `observedVersions` BEFORE clearing `conflictedPages` on confirmed success.
 */
export async function resolveConflictedUpdate(
  id: string,
  request: UpdatePageRequest & { version: number },
  signal?: AbortSignal
): Promise<Page> {
  try {
    const data = await requestJson<{ page: Page }>(`${API_BASE}/pages/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      json: request,
      signal,
      schema: PageEnvelopeSchema,
      fallbackError: 'Failed to update page'
    })
    observeConfirmedPage(data.page)
    return data.page
  } catch (err) {
    if (isVersionConflict(err)) {
      latchTransportConflict(id, request.version)
      throw new PageVersionConflictError(
        id,
        request.version,
        errorMessage(err, 'Failed to update page', CONFLICT_FALLBACK_MESSAGE)
      )
    }
    throw err
  }
}

/**
 * Explicit version-checked resolution convert for a latched page. Keeps the
 * latch intact on failure and updates `observedVersions` BEFORE clearing
 * `conflictedPages` on confirmed success.
 */
export async function resolveConflictedConvert(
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
    observeConfirmedPage(data.page)
    return data
  } catch (err) {
    if (isVersionConflict(err)) {
      latchTransportConflict(id, expectedVersion)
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

/** Soft-deletes pages via chunked POST /api/pages/batch-delete calls. */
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

/** Restores trashed pages via chunked POST /api/pages/batch-restore calls. */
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

export interface BatchMoveOptions {
  /** When false, applies every listed move in order without ancestor dedupe. */
  preserveSubtrees?: boolean
}

/**
 * Moves pages via POST /api/pages/batch-move.
 *
 * When `preserveSubtrees` is false (explicit-order keyboard moves), all moves
 * must commit in one server transaction so a partial move can never happen;
 * lists exceeding `MAX_BATCH_MOVE_PAGES` are rejected before sending any request.
 */
export async function batchMovePages(
  moves: BatchMovePageInput[],
  signal?: AbortSignal,
  options?: BatchMoveOptions
): Promise<string[]> {
  const explicitOrder = options?.preserveSubtrees === false
  if (explicitOrder) {
    if (moves.length === 0) return []
    if (moves.length > MAX_BATCH_MOVE_PAGES) {
      throw new ApiError({
        status: 400,
        code: 'invalid_request',
        message: `Cannot move more than ${MAX_BATCH_MOVE_PAGES} pages in a single explicit-order operation.`,
        retryable: false
      })
    }
    const data = await requestJson<{ movedIds: string[] }>(`${API_BASE}/pages/batch-move`, {
      method: 'POST',
      json: { moves, preserveSubtrees: false },
      signal,
      fallbackError: 'Failed to move pages'
    })
    return data.movedIds
  }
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
