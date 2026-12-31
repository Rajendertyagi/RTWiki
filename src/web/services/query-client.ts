import type { PageDocument, PageSummary } from '@rtwiki/shared/contracts/pages'
import { QueryClient, queryOptions } from '@tanstack/react-query'
import {
  assertRestoreFenceOpen,
  getLifecycleGeneration,
  onLifecycleReset
} from './lifecycle-fence.js'
import * as api from './pages-api.js'

/**
 * Shared TanStack Query key factory for page summaries and full documents.
 * Every surface (main editor, QuickEditDialog, Markdown/Rich includes,
 * snippets, export) shares this one key namespace and one `QueryClient`.
 */
export const pageQueryKeys = {
  all: ['pages'] as const,
  tree: () => [...pageQueryKeys.all, 'tree'] as const,
  lists: () => [...pageQueryKeys.all, 'list'] as const,
  list: (params?: {
    q?: string
    limit?: number
    offset?: number
    template?: boolean
    snippet?: boolean
  }) => [...pageQueryKeys.lists(), params ?? {}] as const,
  documents: () => [...pageQueryKeys.all, 'document'] as const,
  document: (id: string) => [...pageQueryKeys.documents(), id] as const
}

/**
 * Creates a configured `QueryClient` matching RTWiki's HTTP transport contract
 * (`http.ts` already owns bounded idempotent GET retries, so TanStack Query
 * retries are disabled to avoid multiplicative retry amplification).
 */
export function createAppQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: false,
        refetchOnWindowFocus: false,
        staleTime: 30_000
      }
    }
  })
}

/** The single application-wide TanStack QueryClient instance. */
export const appQueryClient = createAppQueryClient()

/**
 * Shared `queryOptions` for loading a single full `PageDocument` by ID.
 * Guards against stale background responses overwriting a newer cached
 * document version.
 */
export function pageDocumentQueryOptions(id: string, client: QueryClient = appQueryClient) {
  return queryOptions<PageDocument>({
    queryKey: pageQueryKeys.document(id),
    queryFn: async ({ signal }) => {
      const startGen = getLifecycleGeneration()
      const fetched = await api.getPage(id, signal)
      if (getLifecycleGeneration() !== startGen) {
        assertRestoreFenceOpen(startGen)
      }
      const existing = client.getQueryData<PageDocument>(pageQueryKeys.document(id))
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
  const key = pageQueryKeys.document(doc.id)
  const existing = client.getQueryData<PageDocument>(key)
  if (existing && doc.version < existing.version) {
    return false
  }
  client.setQueryData<PageDocument>(key, doc)
  return true
}

/** Removes a deleted/trashed `PageDocument` from the TanStack Query cache. */
export function removePageDocumentCache(client: QueryClient, id: string): void {
  client.removeQueries({ queryKey: pageQueryKeys.document(id), exact: true })
}

/**
 * Reconciles cached `PageDocument` entries against a fresh list/tree summary
 * snapshot so includes, snippets, and exports never serve outdated content for
 * pages whose server version advanced (or were removed from an unfiltered tree).
 */
export function reconcileDocumentCacheWithSummaries(
  client: QueryClient,
  summaries: readonly PageSummary[],
  options: { isUnfiltered: boolean }
): void {
  const summaryById = new Map<string, PageSummary>()
  for (const summary of summaries) {
    summaryById.set(summary.id, summary)
  }
  const cachedEntries = client.getQueryCache().findAll({
    queryKey: pageQueryKeys.documents()
  })
  for (const entry of cachedEntries) {
    const doc = entry.state.data as PageDocument | undefined
    if (!doc || typeof doc.id !== 'string') continue
    const summary = summaryById.get(doc.id)
    if (!summary) {
      if (options.isUnfiltered) {
        client.removeQueries({ queryKey: pageQueryKeys.document(doc.id), exact: true })
      }
      continue
    }
    if (summary.version > doc.version) {
      void client.invalidateQueries({
        queryKey: pageQueryKeys.document(doc.id),
        exact: true
      })
    }
  }
}

// Cancel in-flight queries and wipe cached documents/observed versions whenever
// database restoration begins or completes.
onLifecycleReset(() => {
  void appQueryClient.cancelQueries()
  appQueryClient.clear()
  api.resetObservedPageVersions()
})
