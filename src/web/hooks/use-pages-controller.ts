import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { debugLog } from '../diagnostics/debug-log.js'
import type { MoveReconciliation } from '../services/pages-api.js'
import * as api from '../services/pages-api.js'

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
  /**
   * Local, client-only sidebar tree filter. It is deliberately separate from
   * `searchQuery`: changing it never triggers the server-backed `q` request and
   * never replaces the unfiltered `pages` collection.
   */
  sidebarFilter: string
  setSidebarFilter: (value: string) => void
  selectPage: (id: string | null) => void
  createPage: (
    title: string,
    pageType: PageType,
    content?: string,
    templateId?: string
  ) => Promise<Page | null>
  /**
   * Positional moves. Each resolves `true` once the server
   * reconciliation has been applied locally, and `false` on failure
   * (or, for `moveRelative`, when the move is a no-op) — so sequential
   * multi-moves (keyboard indent/outdent, cut/paste) can be ordered
   * and stop at the first failure instead of racing fire-and-forget
   * requests. The optimistic-update/rollback behaviour of
   * `moveToPosition` is unchanged.
   */
  moveTo: (id: string, newParentId: string | null) => Promise<boolean>
  moveRelative: (id: string, delta: number) => Promise<boolean>
  moveToPosition: (id: string, newParentId: string | null, newPosition: number) => Promise<boolean>
  /**
   * Moves many pages in one atomic batch (sidebar-tree Phase 9 multi-drag).
   * No optimistic update: awaits the server, refreshes once, and reports
   * failure through `mutationError` with a refetch so local state always
   * reconciles from server truth. The active page is never changed.
   */
  movePagesBatch: (
    moves: Array<{ id: string; newParentId: string | null; newPosition: number }>
  ) => Promise<boolean>
  createChild: (parentId: string, pageType?: PageType) => Promise<void>
  /** Creates a sibling of `pageId` of the given type, placed directly after it. */
  createSiblingAfter: (pageId: string, pageType: PageType) => Promise<void>
  /** Persists editor content and merges the server-returned page into local state. */
  savePageContent: (id: string, content: string) => Promise<boolean>
  /**
   * Persists a page's icon/colour through the same versioned `updatePage` path
   * content and title use. No second write path: the server captures a revision
   * and enforces the version guard identically for every field.
   */
  savePageIdentity: (id: string, icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
  /**
   * Persists template/snippet marking through the same versioned `updatePage`
   * path identity uses. Omitted flags are left untouched server-side.
   */
  savePageFlags: (
    id: string,
    flags: { isTemplate?: boolean; isSnippet?: boolean }
  ) => Promise<boolean>
  /** Merges a page the server already saved through a dedicated atomic endpoint. */
  applyServerPage: (page: Page) => void
  /**
   * Inserts pages the server already committed (e.g. a confirmed import) into
   * the local list without a round trip. Inserted locally before any async
   * refetch so the selection-sync effect never clears a selection that points at
   * one of these pages mid-flight.
   */
  insertPages: (pages: Page[]) => void
  renamePage: (id: string, title: string) => Promise<boolean>
  duplicatePage: (id: string) => Promise<Page | null>
  deletePage: (id: string) => Promise<boolean>
  /**
   * Soft-deletes many pages in one batch flow (chunked server-side cap).
   * Resolves the ids the server ACTUALLY trashed (a subset of the request
   * when it skipped unknown/already-trashed ids), or `null` on failure —
   * callers must close tabs / clear selection from the returned ids, never
   * from the raw request.
   */
  deletePages: (ids: string[]) => Promise<string[] | null>
  mutationStatus: MutationStatus
  mutationError: string | null
  refreshPages: () => void
}

const SEARCH_DEBOUNCE_MS = 300

export interface PagesControllerOptions {
  /**
   * Flush gate run immediately before any selection change this controller
   * makes itself (`createChild`, `createSiblingAfter`, `createPage`,
   * `duplicatePage` each end in `setSelectedPage(newPage)`). Resolves true
   * only when leaving the current page is safe — i.e. its pending autosave
   * has drained. App supplies its one flush gate (`flushQuietly`, the same
   * gate `handleSelectPage` uses); on false the controller does not select
   * the new page, mirroring `handleSelectPage`'s refusal, and the gate has
   * already surfaced the pending-flush error. Absent (tests, headless
   * harnesses) navigation is ungated.
   *
   * Why inside the controller rather than at each call site: the selection
   * change happens here, after an `await`ed API call, and the mounted
   * editor unmounts the moment it lands — disposing its autosave debounce
   * and silently dropping typed-but-undebounced edits. Gating at the call
   * sites in App would leave every other caller (dashboard, dialogs,
   * workspace `onCreatePage`) one forgotten wrapper away from the same
   * loss. One gate, at the one place selection actually changes.
   *
   * Ordering: the gate runs *before* the creation API call as well as
   * before `setSelectedPage`. A refusal at the first gate creates nothing,
   * so no orphan page is left in the tree unselected. The second gate is
   * still needed: the user can type while the creation `await` is pending,
   * so edits can become pending again after the first flush drained.
   */
  flushBeforeNavigate?: () => Promise<boolean>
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

  // The flush gate is read through a ref so an inline callback from the
  // caller cannot churn the memoised mutations below (the same reason
  // `useAutosave` routes `onSave` through a ref).
  const flushBeforeNavigateRef = useRef(options.flushBeforeNavigate)
  flushBeforeNavigateRef.current = options.flushBeforeNavigate
  const flushGate = useCallback(async (): Promise<boolean> => {
    const gate = flushBeforeNavigateRef.current
    return gate ? gate() : true
  }, [])

  const searchSeqRef = useRef(0)
  const searchAbortRef = useRef<AbortController | null>(null)
  const mutationTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  // Synchronous mirror of `pages` so callbacks (selectPage, insertPages) can
  // resolve ids immediately after a local insert, before React re-renders.
  const pagesRef = useRef<Page[]>([])
  pagesRef.current = pages

  const loadPages = useCallback((query: string | undefined, signal?: AbortSignal) => {
    // Sequence token: a newer load (e.g. the refresh after createPage) must
    // never be overwritten by an older in-flight response resolving later —
    // that stale snapshot once evicted a just-created page from the list and
    // kicked the user back to the dashboard.
    const seq = ++searchSeqRef.current
    setLoading(true)
    setError(null)
    // The hierarchy, sibling-index math, and sidebar rendering all need the
    // complete collection: the default list window (most-recent 50) silently
    // drops older siblings and corrupts drag-and-drop move positions.
    const load = query ? api.listPages(signal, { q: query }) : api.listAllPages(signal)
    load
      .then((result) => {
        if (seq === searchSeqRef.current && !signal?.aborted) {
          setPages(result.pages)
          setLoading(false)
        }
      })
      .catch((err: Error) => {
        if (!signal?.aborted && err.name !== 'AbortError') {
          setError(err.message)
          setLoading(false)
        }
      })
  }, [])

  useEffect(() => {
    searchAbortRef.current?.abort()

    const seq = ++searchSeqRef.current
    const trimmed = searchQuery.trim()

    if (!trimmed) {
      const controller = new AbortController()
      searchAbortRef.current = controller
      loadPages(undefined, controller.signal)
      return () => {
        controller.abort()
      }
    }

    setLoading(true)
    const timer = setTimeout(() => {
      const controller = new AbortController()
      searchAbortRef.current = controller
      api
        .listPages(controller.signal, { q: trimmed })
        .then((result) => {
          if (seq === searchSeqRef.current && !controller.signal.aborted) {
            setPages(result.pages)
            setLoading(false)
            setError(null)
          }
        })
        .catch((err: Error) => {
          if (
            seq === searchSeqRef.current &&
            !controller.signal.aborted &&
            err.name !== 'AbortError'
          ) {
            setError(err.message)
            setLoading(false)
          }
        })
    }, SEARCH_DEBOUNCE_MS)

    return () => {
      clearTimeout(timer)
    }
  }, [searchQuery, loadPages])

  useEffect(() => {
    if (selectedPage) {
      const updated = pages.find((p) => p.id === selectedPage.id) ?? null
      if (updated && updated.updatedAt !== selectedPage.updatedAt) {
        setSelectedPage(updated)
      }
      if (!updated) {
        setSelectedPage(null)
      }
    }
  }, [pages, selectedPage])

  const selectPage = useCallback((id: string | null) => {
    if (id === null) {
      setSelectedPage(null)
      return
    }
    // Resolved through an updater rather than looked up and assigned as a
    // plain value, because a plain value clobbers any selection still queued
    // ahead of it.
    //
    // Creating a page queues `setSelectedPage(newPage)` and then immediately
    // re-selects the same id, because navigation also has to run. The lookup
    // below is against a `pages` snapshot taken *before* the insert was
    // committed, so it missed the page and produced `null` - silently undoing
    // the selection that had just been made. The result was that creating a
    // page appeared to do nothing at all: no tab, no editor, no tree row.
    //
    // An updater sees the pending state, so the already-correct selection is
    // kept. A genuinely different id still resolves from the list, and an id
    // that exists in neither still clears as before. The ref mirror lets a
    // caller select a page inserted synchronously in the same tick.
    setSelectedPage((prev) => {
      if (prev !== null && prev.id === id) return prev
      return pagesRef.current.find((p) => p.id === id) ?? null
    })
  }, [])

  const refreshPages = useCallback(() => {
    const controller = new AbortController()
    loadPages(searchQuery.trim() || undefined, controller.signal)
  }, [loadPages, searchQuery])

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
    setSelectedPage((prev) => (prev && prev.id === result.page.id ? result.page : prev))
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
      const page = pages.find((p) => p.id === id)
      if (!page) return false
      const siblings = pages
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
    [pages, applyMoveReconciliation, scheduleReset]
  )

  /**
   * Moves a page to an explicit destination position (drag-and-drop path).
   *
   * Applies the expected arrangement optimistically, then replaces local
   * state with the authoritative server reconciliation payload. On failure
   * the pre-move snapshot is restored (rollback) and the error status is
   * surfaced. The reconciliation maps by id onto the latest state, so a
   * late response can never clobber newer updates.
   */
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

  /**
   * Moves many pages through the atomic batch-move endpoint (multi-page
   * drag). Unlike `moveToPosition` there is no optimistic arrangement to
   * roll back: the server commits every move or none, and the single
   * refetch below replaces local state with server truth either way — on
   * success the one refresh, on failure the same one refresh plus the
   * mutation error. Selection clearing is the tree's job (it owns the host
   * Set); this controller never touches the active page.
   */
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

  /**
   * Creates a sibling of `pageId` of the given type, placed directly after it
   * in the same parent. The page is first created as the parent's last child
   * (server-side append), then moved to the slot right after the reference
   * page so it reads as an "insert after" rather than an append.
   */
  const createSiblingAfter = useCallback(
    async (pageId: string, pageType: PageType): Promise<void> => {
      const reference = pages.find((p) => p.id === pageId)
      if (!reference) return
      const parentId = reference.parentId ?? null
      try {
        // Flush BEFORE creating, as in `createChild`: refusal creates
        // nothing, so no orphan sibling is left behind.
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
        // Flush again before navigating, as in `createChild` (edits typed
        // during the awaits above are pending again).
        if (!(await flushGate())) return
        setSelectedPage(page)
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to create page'
        setMutationStatus('error')
        setMutationError(message)
      }
    },
    [pages, applyMoveReconciliation, flushGate]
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
        // Flush BEFORE creating, as in `createChild`: on refusal nothing
        // is created, the caller gets `null`, and the user stays put.
        if (!(await flushGate())) {
          setMutationStatus('idle')
          return null
        }
        // With a templateId the server copies the template verbatim and
        // ignores content, so none is sent; without one the caller's content
        // (built-in rich presets) travels exactly as before.
        const page = await api.createPage(
          templateId !== undefined ? { title, pageType, templateId } : { title, pageType, content }
        )
        // Insert into the local list BEFORE refreshing: the selection-sync
        // effect clears selectedPage whenever the list lacks its id, so a
        // bare refreshPages() would bounce the user back to the dashboard
        // while the refetch is in flight.
        setPages((prev) => [page, ...prev.filter((p) => p.id !== page.id)])
        // Flush again before navigating, as in `createChild` (edits typed
        // during the create `await` are pending again). On this refusal
        // the page exists in the tree but is not selected, and the caller
        // is told so by the returned page going unselected —
        // `handleSelectPage`'s failure behaviour (stay, banner already
        // shown by the gate).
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
        // Re-thrown, not swallowed.
        //
        // This returned `null` and kept the message in controller state, so every
        // caller had to *know* to go looking for it. One did not: the Markdown importer
        // did `if (!page) return`, so a refused import reported nothing at all and the
        // user was left believing a file had become a note. The state is still set, so
        // the existing error banner is unchanged; this only makes the failure
        // reportable to a caller that wants to act on it.
        throw err instanceof Error ? err : new Error(message)
      }
    },
    [scheduleReset, flushGate]
  )

  /**
   * Merges a page the server already committed through a dedicated endpoint
   * (a File Note revision, for example). No write is issued here — the caller
   * owns the single transaction — but local state must still learn the new
   * content and version so a later reopen does not show a stale snapshot.
   */
  const applyServerPage = useCallback((page: Page): void => {
    setPages((prev) => prev.map((p) => (p.id === page.id ? page : p)))
    setSelectedPage((prev) => (prev && prev.id === page.id ? page : prev))
  }, [])

  const insertPages = useCallback((incoming: Page[]): void => {
    if (incoming.length === 0) return
    const incomingIds = new Set(incoming.map((p) => p.id))
    const next = [...incoming, ...pagesRef.current.filter((p) => !incomingIds.has(p.id))]
    // Update the ref synchronously so a same-tick selectPage(id) can resolve the
    // imported page before React commits the state update.
    pagesRef.current = next
    setPages(next)
  }, [])

  const savePageContent = useCallback(
    async (id: string, content: string): Promise<boolean> => {
      try {
        const updated = await api.updatePage(id, { content })
        // Merge the server-returned page so a later reopen (without a full
        // reload) reads the persisted content, not a stale list snapshot.
        applyServerPage(updated)
        return true
      } catch {
        debugLog('error', 'error_api_failure', { pageId: id, code: 'update_page_content' })
        return false
      }
    },
    [applyServerPage]
  )

  /**
   * Writes per-page identity through the one versioned update path. The picker
   * is controlled by `selectedPage`, so merging the server-returned page here
   * re-baselines it from the authoritative values (including the new version).
   * A 409 arrives as `PageVersionConflictError`; its server wording is surfaced
   * through `mutationError` (the global error alert) and no local identity
   * state is changed, so the rejected choice is never shown as saved.
   */
  const savePageIdentity = useCallback(
    async (id: string, icon: NoteIcon | null, color: NoteColor | null): Promise<boolean> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        const updated = await api.updatePage(id, { icon, color })
        applyServerPage(updated)
        setMutationStatus('saved')
        scheduleReset()
        return true
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to update page identity'
        setMutationStatus('error')
        setMutationError(message)
        return false
      }
    },
    [applyServerPage, scheduleReset]
  )

  /**
   * Writes template/snippet marking through the one versioned update path,
   * mirroring `savePageIdentity`: the server captures a revision and enforces
   * the version guard identically, and the returned page is merged locally so
   * the tree badge and menu check-state re-baseline from authoritative values.
   */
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
    async (id: string, title: string): Promise<boolean> => {
      setMutationStatus('saving')
      setMutationError(null)
      try {
        // The server returns the authoritative updated page, so local state is
        // patched from it rather than refetched. A rename changes no structure,
        // so there is nothing a refetch could learn that this does not already
        // carry — and `refreshPages()` here cost a full `listAllPages`, which is
        // one HTTP request per 50 pages, and remounted the tree, collapsing the
        // user's expansion on every rename. This is the same reconciliation
        // shape `movePage` and `savePageContent` already use.
        const updated = await api.updatePage(id, { title })
        setPages((prev) => prev.map((p) => (p.id === updated.id ? updated : p)))
        setSelectedPage((prev) => (prev && prev.id === updated.id ? updated : prev))
        setMutationStatus('saved')
        scheduleReset()
        return true
      } catch (err) {
        const message = err instanceof Error ? err.message : 'Failed to rename page'
        setMutationStatus('error')
        setMutationError(message)
        return false
      }
    },
    [scheduleReset]
  )

  /**
   * Duplicates a page and its whole subtree.
   *
   * The refetch is deliberate and not removable the way the rename one was. The
   * response carries only the new subtree *root*; the duplicated descendants are
   * never sent, so without a refetch the tree would show a parent with no
   * children. Duplicating is rare and not a hot path, so paying for it here is
   * the right trade. The obvious alternative — returning the duplicated ids from
   * the endpoint — is a server change with its own tests, and is not worth
   * making for one rarely-used action.
   */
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

  /**
   * Soft-deletes a page.
   *
   * The refetch is deliberate. `softDeletePage` on the server does not cascade:
   * it reparents the deleted page's children onto the deleted page's own parent
   * and shifts every later sibling down to open a gap. That is a structural
   * transformation of the tree, and reproducing it client-side would mean a
   * second implementation of the same rule that could silently disagree with the
   * server. Deleting is rare, so the authoritative refetch is the right trade.
   */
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

  /**
   * Soft-deletes many pages (sidebar multi-select bulk Trash).
   *
   * Mirrors `deletePage` exactly, with the set-membership check in place of
   * the single-id one: one `saving` status, one authoritative refetch (the
   * server reparents children and shifts siblings per page, so the client
   * must not reproduce that math), and the open page cleared only when it is
   * among the ids the server actually trashed — the server may skip a
   * requested id (unknown/already trashed), and clearing the open page for
   * a page that was NOT trashed would strand a living page. On success the
   * exact `trashedIds` are returned so the caller closes tabs for precisely
   * those pages. On failure the caller is told via the returned `null` and
   * the list is refreshed anyway: a later chunk may have failed after
   * earlier chunks committed, and only the server knows which pages are
   * actually gone (the reload then prunes any trashed ids from the
   * selection, leaving the survivors selected for a retry).
   */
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
        // A later chunk can fail after earlier chunks committed: those pages
        // are already trashed server-side, so reconcile from the server
        // before reporting failure or the tree keeps showing them. The
        // success path above refreshes exactly once; this is the failure
        // path's single refresh, not a second one.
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
