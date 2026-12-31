import { parseMarkdownPageContent } from '@rtwiki/shared/schemas/markdown-content'
import { QueryClientContext, useQueries } from '@tanstack/react-query'
import { useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react'
import { ApiError } from '../../services/http.js'
import {
  appQueryClient,
  isPageDocumentCurrent,
  pageDocumentQueryOptions
} from '../../services/query-client.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'
import type { MarkdownIncludeLookupResult } from './markdown-include.js'

import { createMarkdownOptions, type MarkdownOptions } from './markdown-render.js'

export interface MarkdownIncludeDocumentsState {
  markdownOptions: MarkdownOptions
  resolvePageTitle: (id: string) => string | undefined
  resetRenderTracking: () => void
  syncReferencedIncludes: () => void
}

/**
 * Hydrates `:::include` target documents on demand via the shared TanStack Query
 * document cache while preserving exact loading / missing / error / unsupported
 * state separation and avoiding micromark option churn on unrelated keystrokes.
 */
export function useMarkdownIncludeDocuments(
  linkablePages: readonly LinkablePage[],
  pageId: string
): MarkdownIncludeDocumentsState {
  const queryClient = useContext(QueryClientContext) ?? appQueryClient
  const [referencedIncludeIds, setReferencedIncludeIds] = useState<string[]>([])
  const referencedDuringRenderRef = useRef<Set<string>>(new Set())

  const idsToFetch = useMemo(() => {
    if (referencedIncludeIds.length === 0) return []
    const byId = new Map(linkablePages.map((p) => [p.id, p]))
    const missing: string[] = []
    for (const id of referencedIncludeIds) {
      const page = byId.get(id)
      if (page && !page.deletedAt && page.pageType === 'markdown' && page.content === undefined) {
        missing.push(id)
      }
    }
    return missing
  }, [referencedIncludeIds, linkablePages])

  const includeQueries = useQueries(
    {
      queries: idsToFetch.map((id) => pageDocumentQueryOptions(id, queryClient))
    },
    queryClient
  )

  const includeQuerySignature = idsToFetch
    .map((id, idx) => {
      const q = includeQueries[idx]
      const current = isPageDocumentCurrent(queryClient, q?.data) ? '1' : '0'
      return `${id}:${q?.status ?? 'pending'}:${q?.data?.version ?? ''}:${current}:${q?.errorUpdatedAt ?? 0}`
    })
    .join('|')

  // biome-ignore lint/correctness/useExhaustiveDependencies: keyed on `includeQuerySignature` so keystrokes never rebuild micromark options when no include query state changed
  const includeLookupById = useMemo(() => {
    const map = new Map<string, MarkdownIncludeLookupResult>()
    for (let i = 0; i < idsToFetch.length; i += 1) {
      const id = idsToFetch[i]
      if (!id) continue
      const query = includeQueries[i]
      if (!query || query.isPending) {
        map.set(id, { status: 'loading' })
      } else if (query.isError) {
        if (query.error instanceof ApiError && query.error.status === 404) {
          map.set(id, { status: 'missing' })
        } else {
          map.set(id, { status: 'error' })
        }
      } else if (!isPageDocumentCurrent(queryClient, query.data)) {
        map.set(id, { status: 'loading' })
      } else {
        const parsedContent = parseMarkdownPageContent(query.data.content)
        map.set(
          id,
          parsedContent.ok
            ? { status: 'ready', content: parsedContent.value.markdown }
            : { status: 'unsupported', title: query.data.title }
        )
      }
    }
    return map
  }, [includeQuerySignature])

  const resolveInclude = useCallback(
    (id: string): MarkdownIncludeLookupResult => {
      const page = linkablePages.find((candidate) => candidate.id === id)
      if (!page || page.deletedAt) return { status: 'missing' }
      if (page.pageType !== 'markdown') {
        return { status: 'unsupported', title: page.title }
      }
      if (page.content !== undefined) {
        const parsedContent = parseMarkdownPageContent(page.content)
        return parsedContent.ok
          ? { status: 'ready', content: parsedContent.value.markdown }
          : { status: 'unsupported', title: page.title }
      }
      return includeLookupById.get(id) ?? { status: 'loading' }
    },
    [linkablePages, includeLookupById]
  )

  const onTargetReferenced = useCallback((id: string): void => {
    referencedDuringRenderRef.current.add(id)
  }, [])

  const resetRenderTracking = useCallback((): void => {
    referencedDuringRenderRef.current = new Set()
  }, [])

  const syncReferencedIncludes = useCallback((): void => {
    const next = Array.from(referencedDuringRenderRef.current).sort()
    setReferencedIncludeIds((prev) => {
      if (prev.length === next.length && prev.every((id, idx) => id === next[idx])) {
        return prev
      }
      return next
    })
  }, [])

  const resolvePageTitle = useCallback(
    (id: string): string | undefined => {
      const page = linkablePages.find((candidate) => candidate.id === id)
      return page && !page.deletedAt ? page.title : undefined
    },
    [linkablePages]
  )

  const markdownOptions = useMemo(
    () =>
      createMarkdownOptions({
        resolvePageTitle,
        resolveInclude,
        onTargetReferenced,
        hostPageId: pageId
      }),
    [resolvePageTitle, resolveInclude, onTargetReferenced, pageId]
  )

  useEffect(() => {
    syncReferencedIncludes()
  }, [syncReferencedIncludes])

  return {
    markdownOptions,
    resolvePageTitle,
    resetRenderTracking,
    syncReferencedIncludes
  }
}
