import type {
  BatchMovePageInput,
  PageDocument,
  PageSummary,
  PageType
} from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { pageDocumentToSummary } from '@rtwiki/shared/schemas/pages'
import { QueryClientContext, useQuery } from '@tanstack/react-query'
import { useCallback, useContext, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { debugLog } from '../diagnostics/debug-log.js'
import { ApiError } from '../services/http.js'
import {
  getLifecycleGeneration,
  onLifecycleReset,
  onRestoreFenceReleased
} from '../services/lifecycle-fence.js'
import type { MoveReconciliation } from '../services/pages-api.js'
import * as api from '../services/pages-api.js'
import {
  appQueryClient,
  isPageDocumentCurrent,
  pageDocumentQueryOptions,
  pageQueryKeys,
  reconcileDocumentCacheWithSummaries,
  removePageDocumentCache,
  setPageDocumentCache
} from '../services/query-client.js'
import {
  applyMoveToSummaryList,
  arrangeOptimisticMove,
  cancelLoadOwner,
  type LoadOwnerState,
  type MutationStatus,
  mergeInsertedPageSummaries,
  mergeSummariesPreservingNewer,
  type PagesController,
  type PagesControllerOptions,
  reconcileSelectedDocument,
  recordMainEditorMissingConflict,
  recordMainEditorVersionConflict,
  resolveRelativeMoveTarget,
  updateSummaryListFromDocument
} from './pages-controller-reconcile.js'

export type { MutationStatus, PagesController, PagesControllerOptions }
export { arrangeOptimisticMove }

const SEARCH_DEBOUNCE_MS = 300

export function usePagesController(options: PagesControllerOptions = {}): PagesController {
  const queryClient = useContext(QueryClientContext) ?? appQueryClient
  const [pages, setPages] = useState<PageSummary[]>([])
  const [selectedPageId, setSelectedPageId] = useState<string | null>(null)
  const [selectedPage, setSelectedPage] = useState<PageDocument | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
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
  const loadOwnerRef = useRef<LoadOwnerState>({
    seq: 0,
    mutationEpoch: 0,
    controller: null,
    debounceTimer: null
  })
  const mutationTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pagesRef = useRef<PageSummary[]>([])
  pagesRef.current = pages
  const selectedPageIdRef = useRef<string | null>(null)
  selectedPageIdRef.current = selectedPageId
  const selectedPageRef = useRef<PageDocument | null>(null)
  selectedPageRef.current = selectedPage
  const searchQueryRef = useRef(searchQuery)
  searchQueryRef.current = searchQuery

  const selectedPageQuery = useQuery(
    {
      ...pageDocumentQueryOptions(selectedPageId ?? '', queryClient),
      enabled: selectedPageId !== null
    },
    queryClient
  )

  useEffect(
    () =>
      onLifecycleReset(() => {
        const owner = loadOwnerRef.current
        owner.seq += 1
        cancelLoadOwner(owner)
      }),
    []
  )

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      cancelLoadOwner(loadOwnerRef.current)
      if (mutationTimeoutRef.current !== null) {
        clearTimeout(mutationTimeoutRef.current)
        mutationTimeoutRef.current = null
      }
    }
  }, [])

  const beginLoad = useCallback(
    (query: string | undefined, opts?: { debounceMs?: number }): void => {
      const owner = loadOwnerRef.current
      cancelLoadOwner(owner)
      const seq = ++owner.seq
      setLoading(true)
      setError(null)

      const startFetch = (): void => {
        if (!mountedRef.current || seq !== owner.seq) return
        const controller = new AbortController()
        owner.controller = controller
        const startGen = getLifecycleGeneration()
        const startEpoch = owner.mutationEpoch
        const load = query
          ? api.listPages(controller.signal, { q: query })
          : api.listTreePages(controller.signal)
        load
          .then((result) => {
            if (
              mountedRef.current &&
              seq === owner.seq &&
              !controller.signal.aborted &&
              getLifecycleGeneration() === startGen
            ) {
              if (owner.mutationEpoch !== startEpoch) {
                startFetch()
                return
              }
              reconcileDocumentCacheWithSummaries(queryClient, result.pages, {
                isUnfiltered: !query
              })
              setPages((prev) => mergeSummariesPreservingNewer(prev, result.pages))
              setLoading(false)
              setError(null)
            }
          })
          .catch((err: Error) => {
            if (
              mountedRef.current &&
              seq === owner.seq &&
              !controller.signal.aborted &&
              getLifecycleGeneration() === startGen &&
              err.name !== 'AbortError'
            ) {
              setError(err.message)
              setLoading(false)
            }
          })
          .finally(() => {
            if (owner.controller === controller) {
              owner.controller = null
            }
          })
      }

      if (opts?.debounceMs && opts.debounceMs > 0) {
        owner.debounceTimer = setTimeout(() => {
          owner.debounceTimer = null
          startFetch()
        }, opts.debounceMs)
      } else {
        startFetch()
      }
    },
    [queryClient]
  )

  useEffect(
    () =>
      onRestoreFenceReleased(() => {
        if (!mountedRef.current) return
        beginLoad(searchQueryRef.current.trim() || undefined)
        const activeId = selectedPageIdRef.current
        if (activeId) {
          void queryClient.invalidateQueries({
            queryKey: pageQueryKeys.document(activeId),
            exact: true
          })
        }
      }),
    [beginLoad, queryClient]
  )

  useEffect(() => {
    const trimmed = searchQuery.trim()
    beginLoad(trimmed || undefined, trimmed ? { debounceMs: SEARCH_DEBOUNCE_MS } : undefined)
    return () => cancelLoadOwner(loadOwnerRef.current)
  }, [searchQuery, beginLoad])

  // Hydrate selectedPage from the shared TanStack Query document cache without
  // ever overwriting unsaved edits in the main editor.
  useEffect(() => {
    const data = selectedPageQuery.data
    if (!selectedPageId || !data || data.id !== selectedPageId) return
    setSelectedPage((prev) =>
      reconcileSelectedDocument(prev, data, {
        allowHydrateFromNull: true,
        isDirty: Boolean(isSelectedPageDirtyRef.current?.()),
        recordVersionConflict: true
      })
    )
  }, [selectedPageId, selectedPageQuery.data])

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
    if (!selectedPageId || !err || !(err instanceof ApiError) || err.status !== 404) return
    const current = selectedPageRef.current
    if (current && current.id === selectedPageId) {
      handleMissingSelected(selectedPageId, current.version, current.pageType)
    } else {
      setSelectedPageId(null)
      setSelectedPage(null)
    }
  }, [selectedPageId, selectedPageQuery.error, handleMissingSelected])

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
    beginLoad(searchQueryRef.current.trim() || undefined)
  }, [beginLoad])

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
   * Applies an authoritative move reconciliation to local state: the moved
   * page plus both affected sibling position sets.
   */
  const applyMoveReconciliation = useCallback(
    (result: MoveReconciliation, expectedLifecycleGen?: number): void => {
      if (expectedLifecycleGen !== undefined && getLifecycleGeneration() !== expectedLifecycleGen) {
        return
      }
      loadOwnerRef.current.mutationEpoch += 1
      setPageDocumentCache(queryClient, result.page, expectedLifecycleGen)
      setPages((prev) => applyMoveToSummaryList(prev, result))
      setSelectedPage((prev) =>
        reconcileSelectedDocument(prev, result.page, {
          allowHydrateFromNull: false,
          isDirty: Boolean(isSelectedPageDirtyRef.current?.())
        })
      )
    },
    [queryClient]
  )

  /** Reparents a page, appending it at the end of the destination children. */
  const moveTo = useCallback(
    async (id: string, newParentId: string | null): Promise<boolean> => {
      // Oversized positions clamp server-side to the destination end, which
      // is exactly the "append as last child" behaviour the menu promises.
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
      const move = resolveRelativeMoveTarget(pagesRef.current, id, delta)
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
    [applyMoveReconciliation, reportMutationError]
  )

  const moveToPosition = useCallback(
    async (id: string, newParentId: string | null, newPosition: number): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      let rollback: PageSummary[] | null = null
      setPages((prev) => {
        rollback = prev
        return arrangeOptimisticMove(prev, id, newParentId, newPosition)
      })
      try {
        const result = await api.movePage(id, { newParentId, newPosition })
        if (getLifecycleGeneration() !== startGen) return false
        applyMoveReconciliation(result, startGen)
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        if (rollback) setPages(rollback)
        reportMutationError(err, UI_TEXT.errorMovingPage)
        return false
      }
    },
    [applyMoveReconciliation, reportMutationError]
  )

  const movePagesBatch = useCallback(
    async (moves: BatchMovePageInput[]): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        await api.batchMovePages(moves)
        if (getLifecycleGeneration() !== startGen) return false
        setMutationStatus('saved')
        scheduleReset()
        refreshPages()
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, UI_TEXT.errorMovingPages)
        refreshPages()
        return false
      }
    },
    [refreshPages, reportMutationError, scheduleReset]
  )

  /** Creates an untitled child under an existing parent and opens it. */
  const createChild = useCallback(
    async (parentId: string, pageType: PageType = 'rich'): Promise<void> => {
      const startGen = getLifecycleGeneration()
      try {
        // Flush BEFORE creating: on refusal nothing is created and the
        // user stays put, instead of an orphan child left unselected.
        if (!(await flushGate())) return
        if (getLifecycleGeneration() !== startGen) return
        const page = await api.createPage({
          title: UI_TEXT.untitledPage,
          pageType,
          content: '',
          parentId
        })
        if (getLifecycleGeneration() !== startGen) return
        loadOwnerRef.current.mutationEpoch += 1
        setPageDocumentCache(queryClient, page, startGen)
        setPages((prev) => [...prev, pageDocumentToSummary(page)])
        // Flush again before navigating: edits typed while the create
        // `await` was pending are pending again. On this refusal the
        // child exists in the tree unselected and the user stays put,
        // exactly as `handleSelectPage` behaves on a failed flush.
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
      const reference = pagesRef.current.find((p) => p.id === pageId)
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
        loadOwnerRef.current.mutationEpoch += 1
        setPageDocumentCache(queryClient, page, startGen)
        setPages((prev) => [...prev, pageDocumentToSummary(page)])
        const reconciliation = await api.movePage(page.id, {
          newParentId: parentId,
          newPosition: reference.position + 1
        })
        if (getLifecycleGeneration() !== startGen) return
        applyMoveReconciliation(reconciliation, startGen)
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
        loadOwnerRef.current.mutationEpoch += 1
        setPageDocumentCache(queryClient, page, startGen)
        setPages((prev) => [pageDocumentToSummary(page), ...prev.filter((p) => p.id !== page.id)])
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
    [scheduleReset, flushGate, queryClient]
  )

  const applyServerPage = useCallback(
    (page: PageDocument, source?: 'main' | 'quick-edit', expectedLifecycleGen?: number): void => {
      if (expectedLifecycleGen !== undefined && getLifecycleGeneration() !== expectedLifecycleGen) {
        return
      }
      loadOwnerRef.current.mutationEpoch += 1
      setPageDocumentCache(queryClient, page, expectedLifecycleGen)
      setPages((prev) => updateSummaryListFromDocument(prev, page))
      setSelectedPage((prev) =>
        reconcileSelectedDocument(prev, page, {
          allowHydrateFromNull: false,
          isDirty: Boolean(isSelectedPageDirtyRef.current?.()),
          bypassDirtyProtection: source === 'main',
          recordVersionConflict: true
        })
      )
    },
    [queryClient]
  )

  const insertPages = useCallback(
    (incoming: Array<PageSummary | PageDocument>): void => {
      if (incoming.length === 0) return
      const next = mergeInsertedPageSummaries(pagesRef.current, incoming, (doc) =>
        setPageDocumentCache(queryClient, doc)
      )
      loadOwnerRef.current.mutationEpoch += 1
      pagesRef.current = next
      setPages(next)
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

  const savePageIdentity = useCallback(
    async (
      id: string,
      icon: NoteIcon | null,
      color: NoteColor | null,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined
            ? { icon, color, version: expectedVersion }
            : { icon, color }
        )
        if (getLifecycleGeneration() !== startGen) return null
        applyServerPage(updated, source, startGen)
        setMutationStatus('saved')
        scheduleReset()
        return updated
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, 'Failed to update page identity', false)
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          throw err
        }
        return null
      }
    },
    [applyServerPage, reportMutationError, scheduleReset]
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
    async (
      id: string,
      title: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { title, version: expectedVersion } : { title }
        )
        if (getLifecycleGeneration() !== startGen) return null
        applyServerPage(updated, source, startGen)
        setMutationStatus('saved')
        scheduleReset()
        return updated
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, 'Failed to rename page', false)
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          throw err
        }
        return null
      }
    },
    [applyServerPage, reportMutationError, scheduleReset]
  )

  const duplicatePage = useCallback(
    async (id: string): Promise<PageDocument | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        // Flush BEFORE duplicating, as in `createChild`: on refusal
        // nothing is duplicated and the caller gets `null`.
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        if (getLifecycleGeneration() !== startGen) return null
        const page = await api.duplicatePage(id)
        if (getLifecycleGeneration() !== startGen) return null
        loadOwnerRef.current.mutationEpoch += 1
        setPageDocumentCache(queryClient, page, startGen)
        setPages((prev) => [pageDocumentToSummary(page), ...prev.filter((p) => p.id !== page.id)])
        // Flush again before navigating, as in `createChild`: duplicating
        // the open page from the tree used to navigate away from its
        // unflushed edits, including any typed during the duplicate await.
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
    [refreshPages, reportMutationError, scheduleReset, flushGate, queryClient]
  )

  const deletePage = useCallback(
    async (id: string): Promise<boolean> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        await api.deletePage(id)
        if (getLifecycleGeneration() !== startGen) return false
        removePageDocumentCache(queryClient, id)
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPageIdRef.current === id) {
          setSelectedPageId(null)
          setSelectedPage(null)
        }
        refreshPages()
        return true
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return false
        reportMutationError(err, 'Failed to delete page', false)
        return false
      }
    },
    [refreshPages, reportMutationError, scheduleReset, queryClient]
  )

  const deletePages = useCallback(
    async (ids: string[]): Promise<string[] | null> => {
      const startGen = getLifecycleGeneration()
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const trashedIds = await api.batchDeletePages(ids)
        if (getLifecycleGeneration() !== startGen) return null
        for (const trashedId of trashedIds) {
          removePageDocumentCache(queryClient, trashedId)
        }
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPageIdRef.current && trashedIds.includes(selectedPageIdRef.current)) {
          setSelectedPageId(null)
          setSelectedPage(null)
        }
        refreshPages()
        return trashedIds
      } catch (err) {
        if (getLifecycleGeneration() !== startGen) return null
        reportMutationError(err, 'Failed to delete pages', false)
        refreshPages()
        return null
      }
    },
    [refreshPages, reportMutationError, scheduleReset, queryClient]
  )

  const queryDoc =
    selectedPageId !== null &&
    selectedPageQuery.data?.id === selectedPageId &&
    !selectedPageQuery.isError &&
    isPageDocumentCurrent(queryClient, selectedPageQuery.data)
      ? selectedPageQuery.data
      : null
  const effectiveSelectedPage =
    selectedPageId === null
      ? null
      : selectedPage !== null && selectedPage.id === selectedPageId
        ? selectedPage
        : queryDoc
  selectedPageRef.current = effectiveSelectedPage
  const selectedPageError =
    selectedPageId !== null &&
    effectiveSelectedPage === null &&
    selectedPageQuery.error instanceof Error
      ? selectedPageQuery.error.message
      : null
  const selectedPageLoading =
    selectedPageId !== null && effectiveSelectedPage === null && selectedPageError === null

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
