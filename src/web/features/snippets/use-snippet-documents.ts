import { QueryClientContext, useQueries } from '@tanstack/react-query'
import { useContext, useMemo } from 'react'
import {
  appQueryClient,
  isPageDocumentCurrent,
  pageDocumentQueryOptions
} from '../../services/query-client.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'

/**
 * Hydrates full `PageDocument.content` for living snippet pages of the given
 * `pageType` via the shared TanStack Query document cache.
 *
 * Pages that already carry inline `content` (e.g. unit tests) are returned
 * untouched without issuing any network requests.
 */
export function useSnippetDocuments(
  pages: readonly LinkablePage[],
  pageType: 'markdown' | 'code' | 'rich'
): LinkablePage[] {
  const queryClient = useContext(QueryClientContext) ?? appQueryClient

  const missingSnippetIds = useMemo(() => {
    const ids: string[] = []
    for (const page of pages) {
      if (
        page.isSnippet &&
        page.pageType === pageType &&
        !page.deletedAt &&
        page.content === undefined
      ) {
        ids.push(page.id)
      }
    }
    return ids
  }, [pages, pageType])

  const queries = useQueries(
    {
      queries: missingSnippetIds.map((id) => pageDocumentQueryOptions(id, queryClient))
    },
    queryClient
  )

  return useMemo(() => {
    if (missingSnippetIds.length === 0) return pages as LinkablePage[]
    const contentById = new Map<string, string>()
    for (let i = 0; i < missingSnippetIds.length; i += 1) {
      const query = queries[i]
      if (!query || query.isError || !isPageDocumentCurrent(queryClient, query.data)) continue
      contentById.set(missingSnippetIds[i], query.data.content)
    }
    if (contentById.size === 0) return pages as LinkablePage[]
    return pages.map((page) => {
      const content = contentById.get(page.id)
      return content !== undefined ? { ...page, content } : page
    })
  }, [pages, missingSnippetIds, queries, queryClient])
}
