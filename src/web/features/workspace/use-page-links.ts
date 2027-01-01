import { useQuery } from '@tanstack/react-query'
import { useAppQueryClient } from '../../services/query-client.js'
import { type PageLinkEntry, type PageLinkKind, pageQueries } from '../../services/query-options.js'

export type { PageLinkEntry }

/**
 * Shared TanStack Query hook for a page's backlinks and outgoing links.
 *
 * Keyed cleanly by `['pages', 'links', kind, pageId]` so right-sidebar and
 * status-bar consumers deduplicate in-flight requests and share cached results.
 * Preserves the existing consumer rendering contract: `null` while loading or
 * when no page is selected, and `[]` on error (without poisoning the cache).
 */
function useLinkList(
  kind: PageLinkKind,
  pageId: string | null | undefined
): PageLinkEntry[] | null {
  const queryClient = useAppQueryClient()
  const activePageId = pageId ?? ''
  const query = useQuery(
    {
      ...pageQueries.links(kind, activePageId),
      enabled: activePageId.length > 0
    },
    queryClient
  )

  if (!pageId) return null
  if (query.isPending) return null
  if (query.isError) return []
  return query.data
}

/** Pages linking to `pageId`. Invalidated via `pageQueryKeys.links()` on page mutations. */
export function useBacklinks(pageId: string | null | undefined): PageLinkEntry[] | null {
  return useLinkList('backlinks', pageId)
}

/** Pages `pageId` links to. Invalidated via `pageQueryKeys.links()` on page mutations. */
export function useOutgoingLinks(pageId: string | null | undefined): PageLinkEntry[] | null {
  return useLinkList('outgoing', pageId)
}
