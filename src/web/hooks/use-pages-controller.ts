import { useDebouncedValue } from '@mantine/hooks'
import type {
  BatchMovePageInput,
  PageDocument,
  PageSummary,
  PageType
} from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { pageDocumentToSummary } from '@rtwiki/shared/schemas/pages'
import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { debugLog } from '../diagnostics/debug-log.js'
import { ApiError } from '../services/http.js'
import { getLifecycleGeneration, onRestoreFenceReleased } from '../services/lifecycle-fence.js'
import type { MoveReconciliation } from '../services/pages-api.js'
import * as api from '../services/pages-api.js'
import {
  isPageDocumentCurrent,
  pageDocumentQueryOptions,
  pageQueryKeys,
  reconcileDocumentCacheWithSummaries,
  removePageDocumentCache,
  setPageDocumentCache,
  useAppQueryClient
} from '../services/query-client.js'
import { pageQueries } from '../services/query-options.js'
import {
  applyMoveToSummaryList,
  arrangeOptimisticMove,
  cancelAffectedTreeAndDoc,
  invalidateDerivedAfterPageWrite,
  type MutationStatus,
  mergeInsertedPageSummaries,
  mergeSummariesPreservingNewer,
  type PagesController,
  type PagesControllerOptions,
  patchTreeCache,
  reconcileSelectedDocument,
  recordMainEditorMissingConflict,
  recordMainEditorVersionConflict,
  resolveRelativeMoveTarget,
  resolveSelectedPageView,
  shouldRetainSelectedDocument,
  updateSummaryListFromDocument
} from './pages-controller-reconcile.js'

export type { MutationStatus, PagesController, PagesControllerOptions }
export { arrangeOptimisticMove }

const SEARCH_DEBOUNCE_MS = 300
const EMPTY_PAGES: PageSummary[] = []

export function usePagesController(options: PagesControllerOptions = {}): PagesController {
  const queryClient = useAppQueryClient()
  const [selectedPageId, setSelectedPageId] = useState<string | null>(null)
  const [selectedPage, setSelectedPage] = useState<PageDocument | null>(null)
  const [searchQuery, setSearchQuery] = useState('')
  const [sidebarFilter, setSidebarFilter] = useState('')
  const [mutationStatus, setMutationStatus] = useState<MutationStatus>('idle')
  const [mutationError, setMutationError] = useState<string | null>(null)

  const flushBeforeNavigateRef = useRef(options.flushBeforeNavigate)
  flushBeforeNavigateRef.current = options.flushBeforeNavigate
  const isSelectedPageDirtyRef = useRef(options.isSelectedPageDirty)
  isSelectedPageDirtyRef.current = options.isSelectedPageDirty
  const flushGate = useCallback(async (): Promise<boolean> => {
    const gate = flushBeforeNavigateRef.current
    return gate ? gate() : true
  }, [])

  const mountedRef = useRef(true)
  const mutationTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const selectedPageIdRef = useRef<string | null>(null)
  selectedPageIdRef.current = selectedPageId
  const selectedPageRef = useRef<PageDocument | null>(null)
  selectedPageRef.current = selectedPage
  const searchQueryRef = useRef(searchQuery)
  searchQueryRef.current = searchQuery

  const trimmedSearch = searchQuery.trim()
  const [debouncedSearch] = useDebouncedValue(trimmedSearch, SEARCH_DEBOUNCE_MS)
  const effectiveSearch = trimmedSearch === '' ? '' : debouncedSearch
  const isSearching = effectiveSearch.length > 0

  const basePagesQuery = isSearching ? pageQueries.list({ q: effectiveSearch }) : pageQueries.tree()

  const pagesQuery = useQuery(
    {
      ...basePagesQuery,
      queryFn: async (ctx) => {
        if (typeof basePagesQuery.queryFn !== 'function') {
          throw new Error('Pages query function is not available')
        }
        const result = await basePagesQuery.queryFn(ctx)
        reconcileDocumentCacheWithSummaries(queryClient, result.pages, {
          isUnfiltered: !isSearching
        })
        if (!isSearching) {
          const previous = queryClient.getQueryData<api.PagesResult>(pageQueryKeys.tree())?.pages
          if (previous && previous.length > 0) {
            return {
              ...result,
              pages: mergeSummariesPreservingNewer(previous, result.pages)
            }
          }
        }
        return result
      },
      placeholderData: isSearching ? keepPreviousData : undefined
    },
    queryClient
  )

  const pages = pagesQuery.data?.pages ?? EMPTY_PAGES
  const loading = pagesQuery.isPending || pagesQuery.isFetching
  const error = pagesQuery.error instanceof Error ? pagesQuery.error.message : null
  const isSearchPlaceholder = isSearching && pagesQuery.isPlaceholderData

  const selectedPageQuery = useQuery(
    {
      ...pageDocumentQueryOptions(selectedPageId ?? '', queryClient),
      enabled: selectedPageId !== null
    },
    queryClient
  )

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (mutationTimeoutRef.current !== null) {
        clearTimeout(mutationTimeoutRef.current)
        mutationTimeoutRef.current = null
      }
    }
  }, [])

  useEffect(() => {
    return onRestoreFenceReleased((reason) => {
      if (reason === 'completed' && mountedRef.current) {
        setSelectedPage(null)
      }
    })
  }, [])

  const queryDoc =
    selectedPageId !== null &&
    selectedPageQuery.data?.id === selectedPageId &&
    !selectedPageQuery.isError &&
    isPageDocumentCurrent(queryClient, selectedPageQuery.data)
      ? selectedPageQuery.data
      : null

  // Hydrate selectedPage from the shared TanStack Query document cache without
  // ever overwriting unsaved edits in the main editor.
  useEffect(() => {
    if (!queryDoc) return
    setSelectedPage((prev) =>
      reconcileSelectedDocument(prev, queryDoc, {
        allowHydrateFromNull: true,
        isDirty: Boolean(isSelectedPageDirtyRef.current?.()),
        recordVersionConflict: true
      })
    )
  }, [queryDoc])

  const handleMissingSelected = useCallback(
    (pageId: string, version: number, pageType: PageDocument['pageType']) => {
      if (isSelectedPageDirtyRef.current?.()) {
        recordMainEditorMissingConflict(pageId, version, pageType)
      } else {
        setSelectedPageId(null)
        setSelectedPage(null)
      }
    },
    []
  )

  useEffect(() => {
    const err = selectedPageQuery.error
    if (!selectedPageId || !err) return
    if (err instanceof ApiError && err.status === 404) {
      const current = selectedPageRef.current
      if (current && current.id === selectedPageId) {
        handleMissingSelected(selectedPageId, current.version, current.pageType)
      } else {
        setSelectedPageId(null)
        setSelectedPage(null)
      }
      return
    }
    setSelectedPage((prev) =>
      shouldRetainSelectedDocument(
        prev,
        selectedPageId,
        true,
        Boolean(isSelectedPageDirtyRef.current?.()),
        isPageDocumentCurrent(queryClient, prev ?? undefined)
      )
        ? prev
        : null
    )
  }, [selectedPageId, selectedPageQuery.error, handleMissingSelected, queryClient])

  useEffect(() => {
    if (!selectedPage) return
    const updated = pages.find((p) => p.id === selectedPage.id) ?? null
    if (updated) {
      if (updated.version > selectedPage.version) {
        if (isSelectedPageDirtyRef.current?.()) {
          recordMainEditorVersionConflict(
            selectedPage.id,
            selectedPage.version,
            updated.version,
            selectedPage.pageType
          )
        } else {
          void queryClient.invalidateQueries({
            queryKey: pageQueryKeys.document(selectedPage.id),
            exact: true
          })
        }
      }
      return
    }
    if (searchQuery.trim() !== '' || loading) return
    const { id: targetId, version: targetVersion, pageType: targetType } = selectedPage
    const startGen = getLifecycleGeneration()
    void queryClient
      .fetchQuery({ ...pageDocumentQueryOptions(targetId, queryClient), staleTime: 0 })
      .then((serverPage) => {
        if (!mountedRef.current || getLifecycleGeneration() !== startGen) return
        if (selectedPageRef.current?.id !== targetId) return
        if (serverPage.version > targetVersion && !isSelectedPageDirtyRef.current?.()) {
          setSelectedPage(serverPage)
        }
      })
      .catch((err: unknown) => {
        if (!mountedRef.current || getLifecycleGeneration() !== startGen) return
        if (selectedPageRef.current?.id !== targetId) return
        if (err instanceof ApiError && err.status === 404) {
          handleMissingSelected(targetId, targetVersion, targetType)
        }
      })
  }, [pages, selectedPage, searchQuery, loading, queryClient, handleMissingSelected])

  const selectPage = useCallback(
    (id: string | null) => {
      if (id === null) {
        setSelectedPageId(null)
        setSelectedPage(null)
        return
      }
      setSelectedPageId(id)
      const cached = queryClient.getQueryData<PageDocument>(pageQueryKeys.document(id))
      const freshCached = isPageDocumentCurrent(queryClient, cached) ? cached : null
      setSelectedPage((prev) => {
        if (prev !== null && prev.id === id) return prev
        return freshCached
      })
    },
    [queryClient]
  )

  const refreshPages = useCallback(() => {
    const trimmed = searchQueryRef.current.trim()
    const key = trimmed ? pageQueryKeys.list({ q: trimmed }) : pageQueryKeys.tree()
    void queryClient
      .cancelQueries({ queryKey: key, exact: true }, { silent: true })
      .then(() =>
        queryClient.refetchQueries({ queryKey: key, exact: true }, { cancelRefetch: true })
      )
  }, [queryClient])

  const scheduleReset = useCallback(() => {
    if (mutationTimeoutRef.current) clearTimeout(mutationTimeoutRef.current)
    mutationTimeoutRef.current = setTimeout(() => {
      setMutationStatus('idle')
      setMutationError(null)
    }, 2000)
  }, [])

  const reportMutationError = useCallback(
    (err: unknown, fallback: string, reset = true): void => {
      setMutationStatus('error')
      setMutationError(err instanceof Error ? err.message : fallback)
      if (reset) scheduleReset()
    },
    [scheduleReset]
  )

  /**
   * Applies an authoritative move reconciliation to cached tree/document state:
   * the moved page plus both affected sibling position sets, then invalidates
   * filtered list queries.
   */
  const applyMoveReconciliation = useCallback(
    (result: MoveReconciliation, expectedLifecycleGen?: number): void => {
      if (expectedLifecycleGen !== undefined && getLifecycleGeneration() !== expectedLifecycleGen) {
        return
      }
      cancelAffectedTreeAndDoc(queryClient, result.page.id)
      const accepted = setPageDocumentCache(queryClient, result.page, expectedLifecycleGen)
      patchTreeCache(queryClient, (prev) => applyMoveToSummaryList(prev, result))
      if (accepted) {
        setSelectedPage((prev) =>
          reconcileSelectedDocument(prev, result.page, {
            allowHydrateFromNull: false,
            isDirty: Boolean(isSelectedPageDirtyRef.current?.())
          })
        )
      }
      void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
    },
    [queryClient]
  )

  /** Reparents a page, appending it at the end of the destination children. */
  const moveTo = useCallback(
    async (id: string, newParentId: string | null): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      try {
        const result = await api.movePage(id, {
          newParentId,
          newPosition: Number.MAX_SAFE_INTEGER
        })
        if (getLifecycleGeneration() !== startGen) return false
        applyMoveReconciliation(result, startGen)
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, UI_TEXT.errorMovingPage)
        return false
      }
    },
    [applyMoveReconciliation, reportMutationError]
  )

  /** Reorders a page among its own siblings by a relative step. */
  const moveRelative = useCallback(
    async (id: string, delta: number): Promise<boolean> => {
      const currentPages =
        queryClient.getQueryData<api.PagesResult>(pageQueryKeys.tree())?.pages ?? EMPTY_PAGES
      const move = resolveRelativeMoveTarget(currentPages, id, delta)
      if (!move) return false
      const startGen = getLifecycleGeneration()
      try {
        const result = await api.movePage(id, {
          newParentId: move.parentId,
          newPosition: move.target
        })
        if (getLifecycleGeneration() !== startGen) return false
        applyMoveReconciliation(result, startGen)
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, UI_TEXT.errorMovingPage)
        return false
      }
    },
    [applyMoveReconciliation, queryClient, reportMutationError]
  )

  /** Drag-and-drop positional move with optimistic `tree` patch and snapshot rollback on error. */
  const moveToPosition = useCallback(
    async (id: string, newParentId: string | null, newPosition: number): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      await queryClient.cancelQueries(
        { queryKey: pageQueryKeys.tree(), exact: true },
        { silent: true }
      )
      const previousTree = queryClient.getQueryData<api.PagesResult>(pageQueryKeys.tree())
      if (previousTree) {
        queryClient.setQueryData<api.PagesResult>(pageQueryKeys.tree(), {
          ...previousTree,
          pages: arrangeOptimisticMove(previousTree.pages, id, newParentId, newPosition)
        })
      }
      try {
        const result = await api.movePage(id, { newParentId, newPosition })
        if (getLifecycleGeneration() !== startGen) return false
        applyMoveReconciliation(result, startGen)
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        if (previousTree) {
          queryClient.setQueryData<api.PagesResult>(pageQueryKeys.tree(), previousTree)
        }
        reportMutationError(err, UI_TEXT.errorMovingPage)
        return false
      }
    },
    [applyMoveReconciliation, queryClient, reportMutationError]
  )

  const movePagesBatch = useCallback(
    async (
      moves: BatchMovePageInput[],
      options?: { preserveSubtrees?: boolean }
    ): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      try {
        if (!(await flushGate())) return false
        if (getLifecycleGeneration() !== startGen) return false
        setMutationStatus('saving')
        setMutationError(null)
        const movedIds = await api.batchMovePages(moves, undefined, options)
        if (getLifecycleGeneration() !== startGen) return false
        setMutationStatus('saved')
        scheduleReset()
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
        for (const id of movedIds) {
          void queryClient.invalidateQueries({ queryKey: pageQueryKeys.document(id) })
        }
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, UI_TEXT.errorMovingPages)
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() })
        return false
      }
    },
    [flushGate, queryClient, reportMutationError, scheduleReset]
  )

  /** Creates an untitled child under an existing parent and opens it. */
  const createChild = useCallback(
    async (parentId: string, pageType: PageType = 'rich'): Promise<void> => {
      const startGen = getLifecycleGeneration()
      try {
        if (!(await flushGate())) return
        if (getLifecycleGeneration() !== startGen) return
        const page = await api.createPage({
          title: UI_TEXT.untitledPage,
          pageType,
          content: '',
          parentId
        })
        if (getLifecycleGeneration() !== startGen) return
        cancelAffectedTreeAndDoc(queryClient, page.id)
        setPageDocumentCache(queryClient, page, startGen)
        patchTreeCache(queryClient, (prev) => [...prev, pageDocumentToSummary(page)])
        invalidateDerivedAfterPageWrite(queryClient, page.id)
        if (!(await flushGate())) return
        if (getLifecycleGeneration() !== startGen) return
        setSelectedPageId(page.id)
        setSelectedPage(page)
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return
        reportMutationError(err, 'Failed to create page', false)
      }
    },
    [flushGate, queryClient, reportMutationError]
  )

  const createSiblingAfter = useCallback(
    async (pageId: string, pageType: PageType): Promise<void> => {
      const currentPages =
        queryClient.getQueryData<api.PagesResult>(pageQueryKeys.tree())?.pages ?? EMPTY_PAGES
      const reference = currentPages.find((p) => p.id === pageId)
      if (!reference) return
      const parentId = reference.parentId ?? null
      const startGen = getLifecycleGeneration()
      try {
        if (!(await flushGate())) return
        if (getLifecycleGeneration() !== startGen) return
        const page = await api.createPage({
          title: UI_TEXT.untitledPage,
          pageType,
          content: '',
          parentId
        })
        if (getLifecycleGeneration() !== startGen) return
        cancelAffectedTreeAndDoc(queryClient, page.id)
        setPageDocumentCache(queryClient, page, startGen)
        patchTreeCache(queryClient, (prev) => [...prev, pageDocumentToSummary(page)])
        const reconciliation = await api.movePage(page.id, {
          newParentId: parentId,
          newPosition: reference.position + 1
        })
        if (getLifecycleGeneration() !== startGen) return
        applyMoveReconciliation(reconciliation, startGen)
        invalidateDerivedAfterPageWrite(queryClient, reconciliation.page.id)
        if (!(await flushGate())) return
        if (getLifecycleGeneration() !== startGen) return
        setSelectedPageId(reconciliation.page.id)
        setSelectedPage(reconciliation.page)
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return
        reportMutationError(err, 'Failed to create page', false)
      }
    },
    [applyMoveReconciliation, flushGate, queryClient, reportMutationError]
  )

  const createPage = useCallback(
    async (
      title: string,
      pageType: PageType,
      content?: string,
      templateId?: string
    ): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        if (getLifecycleGeneration() !== startGen) return null
        const page = await api.createPage(
          templateId !== undefined ? { title, pageType, templateId } : { title, pageType, content }
        )
        if (getLifecycleGeneration() !== startGen) return null
        cancelAffectedTreeAndDoc(queryClient, page.id)
        setPageDocumentCache(queryClient, page, startGen)
        patchTreeCache(queryClient, (prev) => [
          pageDocumentToSummary(page),
          ...prev.filter((p) => p.id !== page.id)
        ])
        invalidateDerivedAfterPageWrite(queryClient, page.id)
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return page
        }
        if (getLifecycleGeneration() !== startGen) return null
        setSelectedPageId(page.id)
        setSelectedPage(page)
        setMutationStatus('saved')
        scheduleReset()
        return page
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        const message = err instanceof Error ? err.message : 'Failed to create page'
        setMutationStatus('error')
        setMutationError(message)
        throw err instanceof Error ? err : new Error(message)
      }
    },
    [flushGate, queryClient, scheduleReset]
  )

  const applyServerPage = useCallback(
    (page: PageDocument, source?: 'main' | 'quick-edit', expectedLifecycleGen?: number): void => {
      cancelAffectedTreeAndDoc(queryClient, page.id)
      if (!setPageDocumentCache(queryClient, page, expectedLifecycleGen)) return
      patchTreeCache(queryClient, (prev) => updateSummaryListFromDocument(prev, page))
      setSelectedPage((prev) =>
        reconcileSelectedDocument(prev, page, {
          allowHydrateFromNull: false,
          isDirty: Boolean(isSelectedPageDirtyRef.current?.()),
          bypassDirtyProtection: source === 'main',
          recordVersionConflict: true
        })
      )
      invalidateDerivedAfterPageWrite(queryClient, page.id)
    },
    [queryClient]
  )

  const insertPages = useCallback(
    (incoming: Array<PageSummary | PageDocument>): void => {
      if (incoming.length === 0) return
      cancelAffectedTreeAndDoc(queryClient)
      patchTreeCache(queryClient, (prev) =>
        mergeInsertedPageSummaries(prev, incoming, (doc) => setPageDocumentCache(queryClient, doc))
      )
      invalidateDerivedAfterPageWrite(queryClient)
    },
    [queryClient]
  )

  const savePageContent = useCallback(
    async (
      id: string,
      content: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument> => {
      const startGen = getLifecycleGeneration()
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { content, version: expectedVersion } : { content }
        )
        applyServerPage(updated, source, startGen)
        return updated
      } catch (err) {
        debugLog('error', 'error_api_failure', { pageId: id, code: 'update_page_content' })
        throw err
      }
    },
    [applyServerPage]
  )

  const runPagePatch = useCallback(
    async (
      id: string,
      patch: Parameters<typeof api.updatePage>[1],
      fallbackError: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { ...patch, version: expectedVersion } : patch
        )
        if (getLifecycleGeneration() !== startGen) return null
        applyServerPage(updated, source, startGen)
        setMutationStatus('saved')
        scheduleReset()
        return updated
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, fallbackError, false)
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          throw err
        }
        return null
      }
    },
    [applyServerPage, reportMutationError, scheduleReset]
  )

  const savePageIdentity = useCallback(
    (
      id: string,
      icon: NoteIcon | null,
      color: NoteColor | null,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument | null> =>
      runPagePatch(id, { icon, color }, 'Failed to update page identity', expectedVersion, source),
    [runPagePatch]
  )

  const savePageFlags = useCallback(
    async (
      id: string,
      flags: { isTemplate?: boolean; isSnippet?: boolean },
      expectedVersion?: number
    ): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { ...flags, version: expectedVersion } : flags
        )
        if (getLifecycleGeneration() !== startGen) return false
        applyServerPage(updated, undefined, startGen)
        setMutationStatus('saved')
        scheduleReset()
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, 'Failed to update page flags')
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          refreshPages()
        }
        return false
      }
    },
    [applyServerPage, refreshPages, reportMutationError, scheduleReset]
  )

  const renamePage = useCallback(
    (
      id: string,
      title: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument | null> =>
      runPagePatch(id, { title }, 'Failed to rename page', expectedVersion, source),
    [runPagePatch]
  )

  const duplicatePage = useCallback(
    async (id: string): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        if (getLifecycleGeneration() !== startGen) return null
        const page = await api.duplicatePage(id)
        if (getLifecycleGeneration() !== startGen) return null
        cancelAffectedTreeAndDoc(queryClient, page.id)
        setPageDocumentCache(queryClient, page, startGen)
        patchTreeCache(queryClient, (prev) => [
          pageDocumentToSummary(page),
          ...prev.filter((p) => p.id !== page.id)
        ])
        invalidateDerivedAfterPageWrite(queryClient, page.id)
        if (!(await flushGate())) {
          setMutationStatus('idle')
          refreshPages()
          return page
        }
        if (getLifecycleGeneration() !== startGen) return null
        setSelectedPageId(page.id)
        setSelectedPage(page)
        setMutationStatus('saved')
        scheduleReset()
        refreshPages()
        return page
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, 'Failed to duplicate page', false)
        return null
      }
    },
    [flushGate, queryClient, refreshPages, reportMutationError, scheduleReset]
  )

  const deletePage = useCallback(
    async (id: string): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        await api.deletePage(id)
        if (getLifecycleGeneration() !== startGen) return false
        cancelAffectedTreeAndDoc(queryClient, id)
        removePageDocumentCache(queryClient, id)
        patchTreeCache(queryClient, (prev) => prev.filter((p) => p.id !== id))
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPageIdRef.current === id) {
          setSelectedPageId(null)
          setSelectedPage(null)
        }
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.links() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.trash() })
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, 'Failed to delete page', false)
        return false
      }
    },
    [queryClient, reportMutationError, scheduleReset]
  )

  const deletePages = useCallback(
    async (ids: string[]): Promise<string[] | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const trashedIds = await api.batchDeletePages(ids)
        if (getLifecycleGeneration() !== startGen) return null
        cancelAffectedTreeAndDoc(queryClient)
        const trashedSet = new Set(trashedIds)
        for (const trashedId of trashedIds) {
          removePageDocumentCache(queryClient, trashedId)
        }
        patchTreeCache(queryClient, (prev) => prev.filter((p) => !trashedSet.has(p.id)))
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPageIdRef.current && trashedSet.has(selectedPageIdRef.current)) {
          setSelectedPageId(null)
          setSelectedPage(null)
        }
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.links() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.trash() })
        return trashedIds
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, 'Failed to delete pages', false)
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.tree() })
        void queryClient.invalidateQueries({ queryKey: pageQueryKeys.lists() })
        return null
      }
    },
    [queryClient, reportMutationError, scheduleReset]
  )

  const {
    selectedPage: effectiveSelectedPage,
    selectedPageError,
    selectedPageLoading
  } = resolveSelectedPageView({
    selectedPageId,
    selectedPage,
    queryDoc,
    isError: selectedPageQuery.isError,
    error: selectedPageQuery.error,
    isDirty: Boolean(isSelectedPageDirtyRef.current?.()),
    isCurrent: isPageDocumentCurrent(queryClient, selectedPage ?? undefined)
  })
  selectedPageRef.current = effectiveSelectedPage

  return {
    pages,
    selectedPageId,
    selectedPage: effectiveSelectedPage,
    selectedPageLoading,
    selectedPageError,
    loading,
    error,
    searchQuery,
    setSearchQuery,
    isSearchPlaceholder,
    sidebarFilter,
    setSidebarFilter,
    selectPage,
    createPage,
    savePageContent,
    savePageIdentity,
    savePageFlags,
    applyServerPage,
    insertPages,
    moveTo,
    moveRelative,
    moveToPosition,
    movePagesBatch,
    createChild,
    createSiblingAfter,
    renamePage,
    duplicatePage,
    deletePage,
    deletePages,
    mutationStatus,
    mutationError,
    refreshPages
  }
}
