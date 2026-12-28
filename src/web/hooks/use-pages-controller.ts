import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { debugLog } from '../diagnostics/debug-log.js'
import { ApiError } from '../services/http.js'
import type { MoveReconciliation } from '../services/pages-api.js'
import * as api from '../services/pages-api.js'
import { getConflictRecord, recordConflict } from '../services/pages-conflict.js'

export type MutationStatus = 'idle' | 'saving' | 'saved' | 'error'

/**
 * Pure optimistic arrangement for a positional move: mirrors the server's
 * final-index-after-removal semantics so the UI does not wait for the
 * round trip. The authoritative reconciliation replaces this afterwards.
 */
export function arrangeOptimisticMove(
  pages: Page[],
  id: string,
  newParentId: string | null,
  newPosition: number
): Page[] {
  const moved = pages.find((p) => p.id === id)
  if (!moved) return pages
  const originParentId = moved.parentId ?? null
  const others = pages.filter((p) => p.id !== id)

  // Destination siblings (excluding the moved page), insert at the clamped slot.
  const destination = others
    .filter((p) => (p.parentId ?? null) === newParentId)
    .sort((a, b) => a.position - b.position)
  const clamped = Math.max(0, Math.min(newPosition, destination.length))
  const destinationPositions = new Map<string, number>()
  destination.forEach((page, index) => {
    destinationPositions.set(page.id, index)
  })

  // Remaining origin siblings compact back to contiguous positions.
  const originPositions = new Map<string, number>()
  if (newParentId !== originParentId) {
    const remainingOrigin = others
      .filter((p) => (p.parentId ?? null) === originParentId && !destinationPositions.has(p.id))
      .sort((a, b) => a.position - b.position)
    remainingOrigin.forEach((page, index) => {
      originPositions.set(page.id, index)
    })
  }

  return pages.map((page) => {
    if (page.id === id) {
      return { ...moved, parentId: newParentId, position: clamped }
    }
    const destinationPosition = destinationPositions.get(page.id)
    if (destinationPosition !== undefined) return { ...page, position: destinationPosition }
    const originPosition = originPositions.get(page.id)
    if (originPosition !== undefined) return { ...page, position: originPosition }
    return page
  })
}

export interface PagesController {
  pages: Page[]
  selectedPage: Page | null
  loading: boolean
  error: string | null
  searchQuery: string
  setSearchQuery: (query: string) => void
  /** Local, client-only sidebar tree filter (never triggers server search). */
  sidebarFilter: string
  setSidebarFilter: (value: string) => void
  selectPage: (id: string | null) => void
  createPage: (
    title: string,
    pageType: PageType,
    content?: string,
    templateId?: string
  ) => Promise<Page | null>
  moveTo: (id: string, newParentId: string | null) => Promise<boolean>
  moveRelative: (id: string, delta: number) => Promise<boolean>
  moveToPosition: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  movePagesBatch: (
    moves: Array<{ id: string; newParentId: string | null; newPosition: number }>
  ) => Promise<boolean>
  createChild: (parentId: string, pageType?: PageType) => Promise<void>
  /** Creates a sibling of `pageId` of the given type, placed directly after it. */
  createSiblingAfter: (pageId: string, pageType: PageType) => Promise<void>
  savePageContent: (
    id: string,
    content: string,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<Page>
  savePageIdentity: (
    id: string,
    icon: NoteIcon | null,
    color: NoteColor | null,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<Page | null>
  savePageFlags: (
    id: string,
    flags: { isTemplate?: boolean; isSnippet?: boolean }
  ) => Promise<boolean>
  applyServerPage: (page: Page, source?: 'main' | 'quick-edit') => void
  insertPages: (pages: Page[]) => void
  renamePage: (
    id: string,
    title: string,
    expectedVersion?: number,
    source?: 'main' | 'quick-edit'
  ) => Promise<Page | null>
  duplicatePage: (id: string) => Promise<Page | null>
  deletePage: (id: string) => Promise<boolean>
  deletePages: (ids: string[]) => Promise<string[] | null>
  mutationStatus: MutationStatus
  mutationError: string | null
  refreshPages: () => void
}

const SEARCH_DEBOUNCE_MS = 300

export interface PagesControllerOptions {
  /** Flush gate run before controller-initiated selection changes. */
  flushBeforeNavigate?: () => Promise<boolean>
  /** Returns true when the currently mounted main editor holds unsaved edits. */
  isSelectedPageDirty?: () => boolean
}

export function usePagesController(options: PagesControllerOptions = {}): PagesController {
  const [pages, setPages] = useState<Page[]>([])
  const [selectedPage, setSelectedPage] = useState<Page | null>(null)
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
  const loadOwnerRef = useRef<{
    seq: number
    controller: AbortController | null
    debounceTimer: ReturnType<typeof setTimeout> | null
  }>({ seq: 0, controller: null, debounceTimer: null })
  const mutationTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pagesRef = useRef<Page[]>([])
  pagesRef.current = pages
  const selectedPageRef = useRef<Page | null>(null)
  selectedPageRef.current = selectedPage
  const searchQueryRef = useRef(searchQuery)
  searchQueryRef.current = searchQuery

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      const owner = loadOwnerRef.current
      if (owner.debounceTimer !== null) {
        clearTimeout(owner.debounceTimer)
        owner.debounceTimer = null
      }
      owner.controller?.abort()
      owner.controller = null
      if (mutationTimeoutRef.current !== null) {
        clearTimeout(mutationTimeoutRef.current)
        mutationTimeoutRef.current = null
      }
    }
  }, [])

  const beginLoad = useCallback(
    (query: string | undefined, opts?: { debounceMs?: number }): void => {
      const owner = loadOwnerRef.current
      if (owner.debounceTimer !== null) {
        clearTimeout(owner.debounceTimer)
        owner.debounceTimer = null
      }
      owner.controller?.abort()
      owner.controller = null
      const seq = ++owner.seq
      setLoading(true)
      setError(null)

      const startFetch = (): void => {
        if (!mountedRef.current || seq !== owner.seq) return
        const controller = new AbortController()
        owner.controller = controller
        const load = query
          ? api.listPages(controller.signal, { q: query })
          : api.listAllPages(controller.signal)
        load
          .then((result) => {
            if (mountedRef.current && seq === owner.seq && !controller.signal.aborted) {
              setPages(result.pages)
              setLoading(false)
              setError(null)
            }
          })
          .catch((err: Error) => {
            if (
              mountedRef.current &&
              seq === owner.seq &&
              !controller.signal.aborted &&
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
    []
  )

  useEffect(() => {
    const trimmed = searchQuery.trim()
    if (!trimmed) {
      beginLoad(undefined)
    } else {
      beginLoad(trimmed, { debounceMs: SEARCH_DEBOUNCE_MS })
    }
    return () => {
      const owner = loadOwnerRef.current
      if (owner.debounceTimer !== null) {
        clearTimeout(owner.debounceTimer)
        owner.debounceTimer = null
      }
      owner.controller?.abort()
      owner.controller = null
    }
  }, [searchQuery, beginLoad])

  useEffect(() => {
    if (!selectedPage) return
    const updated = pages.find((p) => p.id === selectedPage.id) ?? null
    if (updated) {
      if (updated.version > selectedPage.version) {
        if (isSelectedPageDirtyRef.current?.()) {
          const existing = getConflictRecord(selectedPage.id, 'main')
          if (!existing || existing.serverVersion !== updated.version) {
            recordConflict({
              pageId: selectedPage.id,
              editorId: 'main',
              actionKind: 'content',
              offeredVersion: selectedPage.version,
              serverVersion: updated.version,
              localContent: null,
              pageType: selectedPage.pageType,
              localRevision: 0,
              message: 'This page was changed elsewhere, so your changes were not saved.'
            })
          }
        } else {
          setSelectedPage(updated)
        }
      }
      return
    }
    // Never treat absence from filtered search results or an in-flight load as deletion.
    if (searchQuery.trim() !== '' || loading) return
    const controller = new AbortController()
    const targetId = selectedPage.id
    const targetVersion = selectedPage.version
    const targetType = selectedPage.pageType
    void api
      .getPage(targetId, controller.signal)
      .then((serverPage) => {
        if (!mountedRef.current || controller.signal.aborted) return
        if (selectedPageRef.current?.id !== targetId) return
        if (serverPage.version > targetVersion && !isSelectedPageDirtyRef.current?.()) {
          setSelectedPage(serverPage)
        }
      })
      .catch((err: unknown) => {
        if (!mountedRef.current || controller.signal.aborted) return
        if (selectedPageRef.current?.id !== targetId) return
        if (err instanceof ApiError && err.status === 404) {
          if (isSelectedPageDirtyRef.current?.()) {
            recordConflict({
              pageId: targetId,
              editorId: 'main',
              actionKind: 'content',
              offeredVersion: targetVersion,
              serverVersion: null,
              localContent: null,
              pageType: targetType,
              localRevision: 0,
              serverMissing: true,
              message: 'This page was deleted elsewhere. Your unsaved edits are still here.'
            })
          } else {
            setSelectedPage(null)
          }
        }
      })
    return () => {
      controller.abort()
    }
  }, [pages, selectedPage, searchQuery, loading])

  const selectPage = useCallback((id: string | null) => {
    if (id === null) {
      setSelectedPage(null)
      return
    }
    // Updater avoids clobbering a queued selection from synchronous inserts.
    setSelectedPage((prev) => {
      if (prev !== null && prev.id === id) return prev
      return pagesRef.current.find((p) => p.id === id) ?? null
    })
  }, [])

  const refreshPages = useCallback(() => {
    beginLoad(searchQueryRef.current.trim() || undefined)
  }, [beginLoad])

  const scheduleReset = useCallback(() => {
    if (mutationTimeoutRef.current) {
      clearTimeout(mutationTimeoutRef.current)
    }
    mutationTimeoutRef.current = setTimeout(() => {
      setMutationStatus('idle')
      setMutationError(null)
    }, 2000)
  }, [])

  /**
   * Applies an authoritative move reconciliation to local state: the moved
   * page plus both affected sibling position sets.
   */
  const applyMoveReconciliation = useCallback((result: MoveReconciliation): void => {
    setPages((prev) => {
      const positions = new Map<string, number>()
      for (const s of result.originSiblings) positions.set(s.id, s.position)
      for (const s of result.destinationSiblings) positions.set(s.id, s.position)
      return prev.map((page) => {
        if (page.id === result.page.id) return result.page
        const position = positions.get(page.id)
        return position === undefined ? page : { ...page, position }
      })
    })
    setSelectedPage((prev) => {
      if (!prev || prev.id !== result.page.id) return prev
      if (result.page.version < prev.version) return prev
      if (result.page.version > prev.version && isSelectedPageDirtyRef.current?.()) {
        return prev
      }
      return result.page
    })
  }, [])

  /** Reparents a page, appending it at the end of the destination children. */
  const moveTo = useCallback(
    async (id: string, newParentId: string | null): Promise<boolean> => {
      // Oversized positions clamp server-side to the destination end, which
      // is exactly the "append as last child" behaviour the menu promises.
      try {
        const result = await api.movePage(id, {
          newParentId,
          newPosition: Number.MAX_SAFE_INTEGER
        })
        applyMoveReconciliation(result)
        return true
      } catch (err) {
        setMutationStatus('error')
        setMutationError(err instanceof Error ? err.message : UI_TEXT.errorMovingPage)
        scheduleReset()
        return false
      }
    },
    [applyMoveReconciliation, scheduleReset]
  )

  /** Reorders a page among its own siblings by a relative step. */
  const moveRelative = useCallback(
    async (id: string, delta: number): Promise<boolean> => {
      const currentPages = pagesRef.current
      const page = currentPages.find((p) => p.id === id)
      if (!page) return false
      const siblings = currentPages
        .filter((p) => (p.parentId ?? null) === (page.parentId ?? null))
        .sort((a, b) => a.position - b.position)
      const index = siblings.findIndex((p) => p.id === id)
      const target = Math.min(Math.max(index + delta, 0), siblings.length - 1)
      if (target === index) return false
      try {
        const result = await api.movePage(id, {
          newParentId: page.parentId,
          newPosition: target
        })
        applyMoveReconciliation(result)
        return true
      } catch (err) {
        setMutationStatus('error')
        setMutationError(err instanceof Error ? err.message : UI_TEXT.errorMovingPage)
        scheduleReset()
        return false
      }
    },
    [applyMoveReconciliation, scheduleReset]
  )

  const moveToPosition = useCallback(
    async (id: string, newParentId: string | null, newPosition: number): Promise<boolean> => {
      let rollback: Page[] | null = null
      setPages((prev) => {
        rollback = prev
        return arrangeOptimisticMove(prev, id, newParentId, newPosition)
      })
      try {
        const result = await api.movePage(id, { newParentId, newPosition })
        applyMoveReconciliation(result)
        return true
      } catch (err) {
        if (rollback) setPages(rollback)
        setMutationStatus('error')
        setMutationError(err instanceof Error ? err.message : UI_TEXT.errorMovingPage)
        scheduleReset()
        return false
      }
    },
    [applyMoveReconciliation, scheduleReset]
  )

  const movePagesBatch = useCallback(
    async (
      moves: Array<{ id: string; newParentId: string | null; newPosition: number }>
    ): Promise<boolean> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        await api.batchMovePages(moves)
        setMutationStatus('saved')
        scheduleReset()
        refreshPages()
        return true
      } catch (err) {
        const message = err instanceof Error ? err.message : UI_TEXT.errorMovingPages
        setMutationStatus('error')
        setMutationError(message)
        scheduleReset()
        refreshPages()
        return false
      }
    },
    [refreshPages, scheduleReset]
  )

  /** Creates an untitled child under an existing parent and opens it. */
  const createChild = useCallback(
    async (parentId: string, pageType: PageType = 'rich'): Promise<void> => {
      try {
        // Flush BEFORE creating: on refusal nothing is created and the
        // user stays put, instead of an orphan child left unselected.
        if (!(await flushGate())) return
        const page = await api.createPage({
          title: UI_TEXT.untitledPage,
          pageType,
          content: '',
          parentId
        })
        setPages((prev) => [...prev, page])
        // Flush again before navigating: edits typed while the create
        // `await` was pending are pending again. On this refusal the
        // child exists in the tree unselected and the user stays put,
        // exactly as `handleSelectPage` behaves on a failed flush.
        if (!(await flushGate())) return
        setSelectedPage(page)
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to create page'
        setMutationStatus('error')
        setMutationError(message)
      }
    },
    [flushGate]
  )

  const createSiblingAfter = useCallback(
    async (pageId: string, pageType: PageType): Promise<void> => {
      const reference = pagesRef.current.find((p) => p.id === pageId)
      if (!reference) return
      const parentId = reference.parentId ?? null
      try {
        if (!(await flushGate())) return
        const page = await api.createPage({
          title: UI_TEXT.untitledPage,
          pageType,
          content: '',
          parentId
        })
        setPages((prev) => [...prev, page])
        const reconciliation = await api.movePage(page.id, {
          newParentId: parentId,
          newPosition: reference.position + 1
        })
        applyMoveReconciliation(reconciliation)
        if (!(await flushGate())) return
        setSelectedPage(page)
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to create page'
        setMutationStatus('error')
        setMutationError(message)
      }
    },
    [applyMoveReconciliation, flushGate]
  )

  const createPage = useCallback(
    async (
      title: string,
      pageType: PageType,
      content?: string,
      templateId?: string
    ): Promise<Page | null> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        const page = await api.createPage(
          templateId !== undefined ? { title, pageType, templateId } : { title, pageType, content }
        )
        setPages((prev) => [page, ...prev.filter((p) => p.id !== page.id)])
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return page
        }
        setSelectedPage(page)
        setMutationStatus('saved')
        scheduleReset()
        return page
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to create page'
        setMutationStatus('error')
        setMutationError(message)
        throw err instanceof Error ? err : new Error(message)
      }
    },
    [scheduleReset, flushGate]
  )

  const applyServerPage = useCallback((page: Page, source?: 'main' | 'quick-edit'): void => {
    setPages((prev) => prev.map((p) => (p.id === page.id && page.version >= p.version ? page : p)))
    setSelectedPage((prev) => {
      if (!prev || prev.id !== page.id) return prev
      if (page.version < prev.version) return prev
      if (page.version > prev.version && source !== 'main' && isSelectedPageDirtyRef.current?.()) {
        const existing = getConflictRecord(page.id, 'main')
        if (!existing || existing.serverVersion !== page.version) {
          recordConflict({
            pageId: page.id,
            editorId: 'main',
            actionKind: 'content',
            offeredVersion: prev.version,
            serverVersion: page.version,
            localContent: null,
            pageType: prev.pageType,
            localRevision: 0,
            message: 'This page was changed elsewhere, so your changes were not saved.'
          })
        }
        return prev
      }
      return page
    })
  }, [])

  const insertPages = useCallback((incoming: Page[]): void => {
    if (incoming.length === 0) return
    const incomingIds = new Set(incoming.map((p) => p.id))
    const next = [...incoming, ...pagesRef.current.filter((p) => !incomingIds.has(p.id))]
    pagesRef.current = next
    setPages(next)
  }, [])

  const savePageContent = useCallback(
    async (
      id: string,
      content: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<Page> => {
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { content, version: expectedVersion } : { content }
        )
        applyServerPage(updated, source)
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
    ): Promise<Page | null> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined
            ? { icon, color, version: expectedVersion }
            : { icon, color }
        )
        applyServerPage(updated, source)
        setMutationStatus('saved')
        scheduleReset()
        return updated
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to update page identity'
        setMutationStatus('error')
        setMutationError(message)
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          throw err
        }
        return null
      }
    },
    [applyServerPage, scheduleReset]
  )

  const savePageFlags = useCallback(
    async (id: string, flags: { isTemplate?: boolean; isSnippet?: boolean }): Promise<boolean> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(id, flags)
        applyServerPage(updated)
        setMutationStatus('saved')
        scheduleReset()
        return true
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to update page flags'
        setMutationStatus('error')
        setMutationError(message)
        return false
      }
    },
    [applyServerPage, scheduleReset]
  )

  const renamePage = useCallback(
    async (
      id: string,
      title: string,
      expectedVersion?: number,
      source?: 'main' | 'quick-edit'
    ): Promise<Page | null> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(
          id,
          expectedVersion !== undefined ? { title, version: expectedVersion } : { title }
        )
        applyServerPage(updated, source)
        setMutationStatus('saved')
        scheduleReset()
        return updated
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to rename page'
        setMutationStatus('error')
        setMutationError(message)
        if (expectedVersion !== undefined && err instanceof api.PageVersionConflictError) {
          throw err
        }
        return null
      }
    },
    [applyServerPage, scheduleReset]
  )

  const duplicatePage = useCallback(
    async (id: string): Promise<Page | null> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        // Flush BEFORE duplicating, as in `createChild`: on refusal
        // nothing is duplicated and the caller gets `null`.
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        const page = await api.duplicatePage(id)
        setPages((prev) => [page, ...prev.filter((p) => p.id !== page.id)])
        // Flush again before navigating, as in `createChild`: duplicating
        // the open page from the tree used to navigate away from its
        // unflushed edits, including any typed during the duplicate await.
        if (!(await flushGate())) {
          setMutationStatus('idle')
          refreshPages()
          return page
        }
        setSelectedPage(page)
        setMutationStatus('saved')
        scheduleReset()
        refreshPages()
        return page
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to duplicate page'
        setMutationStatus('error')
        setMutationError(message)
        return null
      }
    },
    [refreshPages, scheduleReset, flushGate]
  )

  const deletePage = useCallback(
    async (id: string): Promise<boolean> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        await api.deletePage(id)
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPage?.id === id) {
          setSelectedPage(null)
        }
        refreshPages()
        return true
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to delete page'
        setMutationStatus('error')
        setMutationError(message)
        return false
      }
    },
    [refreshPages, scheduleReset, selectedPage]
  )

  const deletePages = useCallback(
    async (ids: string[]): Promise<string[] | null> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const trashedIds = await api.batchDeletePages(ids)
        setMutationStatus('saved')
        scheduleReset()
        if (selectedPage && trashedIds.includes(selectedPage.id)) {
          setSelectedPage(null)
        }
        refreshPages()
        return trashedIds
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to delete pages'
        setMutationStatus('error')
        setMutationError(message)
        refreshPages()
        return null
      }
    },
    [refreshPages, scheduleReset, selectedPage]
  )

  return {
    pages,
    selectedPage,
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
