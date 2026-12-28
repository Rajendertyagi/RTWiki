import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { RecoveryActor, RevisionCaptureKind } from '@rtwiki/shared/schemas/recovery'
import { ApiError, requestJson, requestRaw } from '../../services/http.js'
import { PAGE_TYPE_REGISTRY } from '../pages/page-type-registry.js'

/**
 * One revision as returned by `GET /api/pages/:id/revisions`.
 *
 * The field names mirror `RevisionSnapshot` in the page repository, which is
 * what the route serialises directly. Only the fields the panel displays are
 * described here; the snapshot payloads are intentionally left as opaque
 * strings because the panel never interprets them.
 */
export interface PageRevision {
  id: string
  pageId: string
  version: number
  title: string
  content: string
  pageType: string
  parentId: string | null
  position: number
  searchContent: string | null
  childrenSnapshot: string | null
  linksSnapshot: string | null
  captureKind: RevisionCaptureKind
  actor: RecoveryActor
  capturedAt: string
  createdAt: string
}

export type FetchRevisionsResult =
  | { ok: true; revisions: PageRevision[] }
  | { ok: false; status: number }

export type RestoreRevisionResult =
  | { ok: true }
  | { ok: false; status: number; code: string | null }

export function knownPageType(value: string): PageType | null {
  return Object.hasOwn(PAGE_TYPE_REGISTRY, value) ? (value as PageType) : null
}

/**
 * Reads the machine-readable code beside the human message. A malformed or
 * non-JSON error body is not an excuse to guess: the caller still gets the
 * status and a null code, and falls back to the generic failure sentence.
 */
function readErrorCodeFromText(text: string): string | null {
  try {
    const body = (text.trim() ? JSON.parse(text) : null) as { code?: unknown } | null
    return body && typeof body.code === 'string' ? body.code : null
  } catch {
    return null
  }
}

export async function fetchPageRevisions(pageId: string): Promise<FetchRevisionsResult> {
  try {
    const data = await requestJson<{ revisions: PageRevision[] }>(
      `/api/pages/${encodeURIComponent(pageId)}/revisions`
    )
    return { ok: true, revisions: data.revisions }
  } catch (err) {
    if (err instanceof ApiError && err.status !== undefined) {
      return { ok: false, status: err.status }
    }
    return { ok: false, status: 0 }
  }
}

export async function restorePageRevision(
  pageId: string,
  revisionId: string
): Promise<RestoreRevisionResult> {
  try {
    const { response, text } = await requestRaw(
      `/api/pages/${encodeURIComponent(pageId)}/revisions/${encodeURIComponent(revisionId)}/restore`,
      { method: 'POST' }
    )
    if (!response.ok) {
      return { ok: false, status: response.status, code: readErrorCodeFromText(text) }
    }
    return { ok: true }
  } catch {
    return { ok: false, status: 0, code: null }
  }
}
