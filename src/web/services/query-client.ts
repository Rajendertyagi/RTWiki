import type { PageDocument, PageSummary } from '@rtwiki/shared/contracts/pages'
import {
  QueryClient,
  QueryClientContext,
  type QueryObserver,
  queryOptions
} from '@tanstack/react-query'
import { useContext } from 'react'
import {
  assertRestoreFenceOpen,
  getLifecycleGeneration,
  isCloseReadsSuppressed,
  isRestoreBlocked,
  onLifecycleReset,
  onRestoreFenceReleased,
  setCloseReadsSuppressed
} from './lifecycle-fence.js'
import * as api from './pages-api.js'
import { pageQueryKeys } from './query-options.js'

export { pageQueryKeys }

/**
 * Creates a configured `QueryClient` matching RTWiki's offline-first loopback
 * HTTP transport contract:
 * - `networkMode: 'always'` on queries and mutations so localhost `127.0.0.1`
 *   never pauses when Windows reports offline/airplane mode.
 * - `retry: false` because `http.ts` already owns bounded idempotent GET retries.
 * - Explicit `staleTime` and built-in `gcTime` only (no custom cache eviction).
 */
const trackedClients = new Set<WeakRef<QueryClient>>()
const detachedObserversByClient = new WeakMap<QueryClient, Set<QueryObserver>>()

function forEachTrackedClient(fn: (client: QueryClient) => void): void {
  for (const ref of trackedClients) {
    const client = ref.deref()
    if (!client) {
      trackedClients.delete(ref)
      continue
    }
    fn(client)
  }
}

function attachCloseQuiesceGuards(client: QueryClient): void {
  const rawInvalidateQueries = client.invalidateQueries.bind(client)
  client.invalidateQueries = ((filters, options) => {
    if (isCloseReadsSuppressed()) {
      return rawInvalidateQueries({ ...filters, refetchType: 'none' }, options)
    }
    return rawInvalidateQueries(filters, options)
  }) as typeof client.invalidateQueries

  const rawRefetchQueries = client.refetchQueries.bind(client)
  client.refetchQueries = ((filters, options) => {
    if (isCloseReadsSuppressed()) {
      return Promise.resolve()
    }
    return rawRefetchQueries(filters, options)
  }) as typeof client.refetchQueries

  const rawPrefetchQuery = client.prefetchQuery.bind(client)
  client.prefetchQuery = ((options) => {
    if (isCloseReadsSuppressed()) {
      return Promise.resolve()
    }
    return rawPrefetchQuery(options)
  }) as typeof client.prefetchQuery

  client.getQueryCache().subscribe((event) => {
    if (isCloseReadsSuppressed() && event.type === 'updated' && event.action.type === 'fetch') {
      void event.query.cancel({ silent: true })
    }
  })
}

export function createAppQueryClient(): QueryClient {
  const client = new QueryClient({
    defaultOptions: {
      queries: {
        networkMode: 'always',
        retry: false,
        refetchOnWindowFocus: false,
        staleTime: 30_000,
        gcTime: 5 * 60_000
      },
      mutations: {
        networkMode: 'always',
        retry: false
      }
    }
  })
  attachCloseQuiesceGuards(client)
  trackedClients.add(new WeakRef(client))
  return client
}

/** The single application-wide TanStack QueryClient instance. */
export const appQueryClient = createAppQueryClient()

/**
 * Resolves the nearest `QueryClientProvider` client, falling back to the
 * singleton `appQueryClient` for standalone hook/component unit tests.
 */
export function useAppQueryClient(): QueryClient {
  return useContext(QueryClientContext) ?? appQueryClient
}

/**
 * Tracks the highest known server `version` per page ID observed from summary
 * snapshots (`reconcileDocumentCacheWithSummaries`) for each `QueryClient`.
 * Prevents a slow initial `GET /api/pages/:id` started before a tree refresh
 * from populating the cache with stale content once it resolves.
 */
const knownSummaryVersionsByClient = new WeakMap<QueryClient, Map<string, number>>()

function getKnownSummaryVersions(client: QueryClient): Map<string, number> {
  let map = knownSummaryVersionsByClient.get(client)
  if (!map) {
    map = new Map<string, number>()
    knownSummaryVersionsByClient.set(client, map)
  }
  return map
}

function recordKnownSummaryVersion(client: QueryClient, id: string, version: number): void {
  const map = getKnownSummaryVersions(client)
  const prev = map.get(id)
  if (prev === undefined || version > prev) {
    map.set(id, version)
  }
}

/**
 * Maximum TanStack Query retries when `GET /api/pages/:id` resolves with a
 * document version older than the latest known summary snapshot.
 */
export const MAX_STALE_DOCUMENT_RETRIES = 3

/**
 * Thrown by `pageDocumentQueryOptions.queryFn` when a fetched document is
 * older than the latest known server summary version so TanStack Query's
 * native bounded retry mechanism re-fetches instead of caching stale content.
 */
export class StaleDocumentVersionError extends Error {
  readonly pageId: string
  readonly receivedVersion: number
  readonly knownVersion: number
  readonly lifecycleGeneration: number

  constructor(
    pageId: string,
    receivedVersion: number,
    knownVersion: number,
    lifecycleGeneration: number
  ) {
    super(
      `Page ${pageId} returned stale version ${receivedVersion} behind known version ${knownVersion}`
    )
    this.name = 'StaleDocumentVersionError'
    this.pageId = pageId
    this.receivedVersion = receivedVersion
    this.knownVersion = knownVersion
    this.lifecycleGeneration = lifecycleGeneration
  }
}

/**
 * Preserves the initial lifecycle generation across all TanStack Query retry
 * attempts of a single query execution (TanStack Query v5 reuses the same
 * `AbortSignal` across retries of one execution and creates a fresh signal for
 * subsequent refetches).
 */
const fetchLifecycleGenBySignal = new WeakMap<AbortSignal, number>()

function resolveFetchLifecycleGeneration(signal: AbortSignal): number {
  let startGen = fetchLifecycleGenBySignal.get(signal)
  if (startGen === undefined) {
    startGen = getLifecycleGeneration()
    fetchLifecycleGenBySignal.set(signal, startGen)
  }
  return startGen
}

/**
 * Returns true when `doc` satisfies the latest known summary version tracked
 * for `client` (or no summary version has been recorded yet).
 */
export function isPageDocumentCurrent(
  client: QueryClient,
  doc: PageDocument | undefined
): doc is PageDocument {
  if (!doc) return false
  const knownVersion = knownSummaryVersionsByClient.get(client)?.get(doc.id)
  return knownVersion === undefined || doc.version >= knownVersion
}

/** @internal Test helper to clear tracked summary versions between cases. */
export function __resetKnownSummaryVersionsForTests(client: QueryClient = appQueryClient): void {
  knownSummaryVersionsByClient.get(client)?.clear()
}

/**
 * Shared `queryOptions` for loading a single full `PageDocument` by ID.
 * Uses TanStack Query's native bounded retry + AbortSignal cancellation so
 * stale responses behind a newer tree summary snapshot are never accepted or
 * cached, and lifecycle generation is preserved across all retry attempts.
 */
export function pageDocumentQueryOptions(id: string, client: QueryClient = appQueryClient) {
  return queryOptions<PageDocument>({
    queryKey: pageQueryKeys.document(id),
    retry: (failureCount, error) =>
      error instanceof StaleDocumentVersionError &&
      error.lifecycleGeneration === getLifecycleGeneration() &&
      failureCount < MAX_STALE_DOCUMENT_RETRIES,
    retryDelay: 0,
    queryFn: async ({ signal }) => {
      const startGen = resolveFetchLifecycleGeneration(signal)
      if (getLifecycleGeneration() !== startGen) {
        assertRestoreFenceOpen(startGen)
      }
      const fetched = await api.getPage(id, signal)
      if (getLifecycleGeneration() !== startGen) {
        assertRestoreFenceOpen(startGen)
      }
      const knownVersion = knownSummaryVersionsByClient.get(client)?.get(id)
      const existing = client.getQueryData<PageDocument>(pageQueryKeys.document(id))
      if (knownVersion !== undefined && fetched.version < knownVersion) {
        if (existing && existing.version >= knownVersion) {
          return existing
        }
        throw new StaleDocumentVersionError(id, fetched.version, knownVersion, startGen)
      }
      if (existing && existing.version > fetched.version) {
        return existing
      }
      return fetched
    }
  })
}

/**
 * Monotonically writes a confirmed `PageDocument` into the TanStack Query
 * cache, rejecting any response older than the currently cached version or
 * superseded by a lifecycle generation bump.
 */
export function setPageDocumentCache(
  client: QueryClient,
  doc: PageDocument,
  expectedLifecycleGen?: number
): boolean {
  if (expectedLifecycleGen !== undefined && getLifecycleGeneration() !== expectedLifecycleGen) {
    return false
  }
  if (!isPageDocumentCurrent(client, doc)) {
    return false
  }
  const key = pageQueryKeys.document(doc.id)
  const existing = client.getQueryData<PageDocument>(key)
  if (existing && doc.version < existing.version) {
    return false
  }
  recordKnownSummaryVersion(client, doc.id, doc.version)
  client.setQueryData<PageDocument>(key, doc)
  return true
}

/** Removes a deleted/trashed `PageDocument` from the TanStack Query cache. */
export function removePageDocumentCache(client: QueryClient, id: string): void {
  knownSummaryVersionsByClient.get(client)?.delete(id)
  client.removeQueries({ queryKey: pageQueryKeys.document(id), exact: true })
}

/**
 * Reconciles cached and in-flight `PageDocument` queries against a fresh
 * list/tree summary snapshot so includes, snippets, and exports never serve
 * outdated content for pages whose server version advanced (or were removed
 * from an unfiltered tree).
 */
export function reconcileDocumentCacheWithSummaries(
  client: QueryClient,
  summaries: readonly PageSummary[],
  options: { isUnfiltered: boolean }
): void {
  const summaryById = new Map<string, PageSummary>()
  for (const summary of summaries) {
    summaryById.set(summary.id, summary)
    recordKnownSummaryVersion(client, summary.id, summary.version)
  }
  if (options.isUnfiltered) {
    const known = knownSummaryVersionsByClient.get(client)
    if (known) {
      for (const id of known.keys()) {
        if (!summaryById.has(id)) {
          known.delete(id)
        }
      }
    }
  }
  const cachedEntries = client.getQueryCache().findAll({
    queryKey: pageQueryKeys.documents()
  })
  for (const entry of cachedEntries) {
    const doc = entry.state.data as PageDocument | undefined
    const keyId = typeof entry.queryKey[2] === 'string' ? entry.queryKey[2] : undefined
    const id = doc?.id ?? keyId
    if (!id) continue
    const summary = summaryById.get(id)
    if (!summary) {
      if (options.isUnfiltered) {
        void client.cancelQueries({ queryKey: pageQueryKeys.document(id), exact: true })
        client.removeQueries({ queryKey: pageQueryKeys.document(id), exact: true })
      }
      continue
    }
    if (!doc || summary.version > doc.version) {
      void client.invalidateQueries({
        queryKey: pageQueryKeys.document(id),
        exact: true
      })
    }
  }
}

function reconcileActiveQueriesAfterRelease(client: QueryClient): void {
  const detached = detachedObserversByClient.get(client)
  if (detached && detached.size > 0) {
    for (const observer of detached) {
      if (observer.hasListeners()) {
        observer.setOptions(observer.options)
      }
    }
    detached.clear()
  }
  void client.invalidateQueries({ refetchType: 'active' })
}

/**
 * Toggles close-quiescence read suppression across all tracked `QueryClient`
 * instances. While engaged, in-flight queries are cancelled silently and new
 * reads (including invalidations triggered by flush saves) are suppressed
 * without blocking dirty-editor flush mutations. On release, any active
 * queries that were invalidated or detached while quiesced are reconciled.
 */
export function setQueryClientCloseQuiesced(quiesced: boolean): void {
  setCloseReadsSuppressed(quiesced)
  if (quiesced) {
    forEachTrackedClient((client) => {
      void client.cancelQueries(undefined, { silent: true })
    })
    return
  }
  if (isRestoreBlocked()) return
  forEachTrackedClient((client) => {
    const detached = detachedObserversByClient.get(client)
    if (detached && detached.size > 0) {
      reconcileActiveQueriesAfterRelease(client)
    } else {
      void client.refetchQueries({ type: 'active', stale: true })
    }
  })
}

// Cancel in-flight queries (silently; never abort/roll back running writes) and
// wipe cached documents/observed versions whenever database restoration begins
// or completes. Active observers are recorded before `clear()` so a restore
// refusal or completion can re-attach and reload all active queries (not only
// page queries).
onLifecycleReset(() => {
  forEachTrackedClient((client) => {
    let detached = detachedObserversByClient.get(client)
    if (!detached) {
      detached = new Set<QueryObserver>()
      detachedObserversByClient.set(client, detached)
    }
    for (const query of client.getQueryCache().getAll()) {
      for (const observer of query.observers) {
        if (observer.hasListeners()) {
          detached.add(observer)
        }
      }
    }
    knownSummaryVersionsByClient.get(client)?.clear()
    void client.cancelQueries(undefined, { silent: true })
    client.clear()
  })
  api.resetObservedPageVersions()
})

// Reconcile all active queries (pages, settings, schedule, trash, backups,
// links, history) whenever the restore barrier releases (completion or refusal).
onRestoreFenceReleased(() => {
  if (isCloseReadsSuppressed()) return
  forEachTrackedClient((client) => {
    reconcileActiveQueriesAfterRelease(client)
  })
})
