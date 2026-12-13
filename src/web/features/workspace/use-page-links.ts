import { useEffect, useState } from 'react'
import { getBacklinks, getOutgoingLinks } from '../../services/pages-api.js'

/**
 * One shared store for a page's backlinks and outgoing links.
 *
 * The right sidebar and the status bar both list a page's links, and each
 * used to fetch them independently — the same request twice per page, and
 * again on every save — with the sidebar additionally recording its cache
 * key *before* the fetch, so a failed fetch poisoned the key and the empty
 * result stuck until the page's `updatedDate` changed or the panel remounted.
 *
 * Here the cache key is recorded only on success, concurrent consumers of
 * the same key share one in-flight request, and a failure caches nothing:
 * the next mount (or the next `refreshKey` change) retries. Consumers keep
 * their previous rendering contract — `null` while loading / not applicable,
 * `[]` on failure — so neither surface changes visually.
 */

export interface PageLinkEntry {
  id: string
  title: string
  snippet: string | null
}

type LinkKind = 'backlinks' | 'outgoing'

const cache = new Map<string, PageLinkEntry[]>()
const inFlight = new Map<string, Promise<PageLinkEntry[]>>()

function cacheKey(kind: LinkKind, pageId: string, refreshKey: string | undefined): string {
  return `${kind}:${pageId}:${refreshKey ?? ''}`
}

function fetchLinks(kind: LinkKind, pageId: string): Promise<PageLinkEntry[]> {
  return kind === 'backlinks' ? getBacklinks(pageId) : getOutgoingLinks(pageId)
}

/**
 * Loads one link list through the shared store: a cached success is returned
 * as-is, an in-flight request for the same key is joined rather than
 * duplicated, and only a success is cached. A failure rejects and leaves
 * both maps without the key, so the next caller retries.
 *
 * No consumer `AbortSignal` is forwarded: aborting on one consumer's
 * unmount would cancel the shared flight for the other, and would discard
 * a result the cache could have kept. Consumers guard their own setState
 * with a cancelled flag instead.
 */
function loadLinks(
  kind: LinkKind,
  pageId: string,
  refreshKey: string | undefined
): Promise<PageLinkEntry[]> {
  const key = cacheKey(kind, pageId, refreshKey)
  const cached = cache.get(key)
  if (cached !== undefined) return Promise.resolve(cached)
  const pending = inFlight.get(key)
  if (pending !== undefined) return pending

  const flight = fetchLinks(kind, pageId)
    .then((entries) => {
      cache.set(key, entries)
      return entries
    })
    .finally(() => {
      inFlight.delete(key)
    })
  inFlight.set(key, flight)
  return flight
}

function useLinkList(
  kind: LinkKind,
  pageId: string | null | undefined,
  refreshKey: string | undefined
): PageLinkEntry[] | null {
  const [entries, setEntries] = useState<PageLinkEntry[] | null>(() => {
    if (!pageId) return null
    return cache.get(cacheKey(kind, pageId, refreshKey)) ?? null
  })

  useEffect(() => {
    if (!pageId) {
      setEntries(null)
      return
    }
    const key = cacheKey(kind, pageId, refreshKey)
    const cached = cache.get(key)
    if (cached !== undefined) {
      setEntries(cached)
      return
    }
    let cancelled = false
    setEntries(null)
    loadLinks(kind, pageId, refreshKey)
      .then((loaded) => {
        if (!cancelled) setEntries(loaded)
      })
      .catch(() => {
        // Degrade to the empty state, exactly as both surfaces did before —
        // but nothing was cached, so a remount or a refresh retries.
        if (!cancelled) setEntries([])
      })
    return () => {
      cancelled = true
    }
  }, [kind, pageId, refreshKey])

  return entries
}

/** Pages linking to `pageId`. `refreshKey` (the page's updatedAt) refetches after a save. */
export function useBacklinks(
  pageId: string | null | undefined,
  refreshKey?: string
): PageLinkEntry[] | null {
  return useLinkList('backlinks', pageId, refreshKey)
}

/** Pages `pageId` links to. `refreshKey` (the page's updatedAt) refetches after a save. */
export function useOutgoingLinks(
  pageId: string | null | undefined,
  refreshKey?: string
): PageLinkEntry[] | null {
  return useLinkList('outgoing', pageId, refreshKey)
}

/** Test-only reset: the store is module state, so a test process needs a way to start clean. */
export function __resetPageLinksCacheForTests(): void {
  cache.clear()
  inFlight.clear()
}
